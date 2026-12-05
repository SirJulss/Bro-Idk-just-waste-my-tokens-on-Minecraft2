//! WP-E: the real production side behind the streamer (STREAMING.md §3.8, §5.2, §7.7, §7.12).
//!
//! The analytic mock producer of WP-D claims the outcome of every chunk of the cube world
//! (class, summary, subtree-empty) and the timing rules of the modes; the real producer must
//! agree with it command for command: Inline and Deterministic runs of the same flight with
//! edits give identical sink command logs with either producer. Realtime runs on a real job
//! system validate every frame and hold the meshes the analytic summaries predict, and failing
//! or panicking builds are contained.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::ids::{BlockStateId, GridId};
use cp_core::math::{DVec3, IVec3};
use cp_jobs::{JobSystem, WorkerPolicy};
use cp_mesh::{ChunkMesh, Layer};
use cp_stream::{
    FrameReport, GridDesc, GridFrame, GridView, MeshBackend, StreamConfig, StreamFrame, StreamMode,
    Streamer, ViewDesc, ViewId,
};
use cp_voxel::{CellEdit, EditReceipt, VoxelSnapshot, VoxelWorld};

use crate::mock::{
    GRID, Harness, MockMesh, MockProducer, MockSink, Op, WorldSpec, grid_view, lock, primary_desc,
    stream_tables, summary_of, test_config,
};

/// A backend for the real producer whose meshes carry what the mock's carry: the uploaded
/// quads (every regular range, opaque and fluid walls) and the regular ones.
pub struct RealBackend {
    /// Prepares so far.
    pub calls: AtomicU64,
}

impl RealBackend {
    pub fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
        }
    }
}

/// Uploaded and regular quads of a mesh (STREAMING.md §5.3).
pub fn uploaded(mesh: &ChunkMesh) -> (u32, u32) {
    let mut quads = 0;
    let mut regular = 0;
    for layer in Layer::ALL {
        let ranges = mesh.layer(layer);
        regular += ranges.regular_len();
        quads += ranges.regular_len();
        if layer != Layer::Cutout {
            quads += ranges.wall_len();
        }
    }
    (quads as u32, regular as u32)
}

impl MeshBackend for RealBackend {
    type Mesh = MockMesh;

    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<MockMesh, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let (quads, regular) = uploaded(mesh);
        Ok(MockMesh {
            key,
            rev: 0,
            bytes: 64 + 8 * u64::from(quads),
            regular,
        })
    }

    fn bytes(mesh: &MockMesh) -> u64 {
        mesh.bytes
    }
}

/// One streamed grid of a [`Drive`].
pub struct DriveGrid {
    pub spec: WorldSpec,
    pub grid: GridId,
    pub world: VoxelWorld,
    pub snapshot: Arc<VoxelSnapshot>,
    pub receipts: Vec<EditReceipt>,
    pub views: Vec<GridView>,
}

/// A streamer of any backend with mock meshes, a recording sink and analytic grids: the
/// harness of `mock.rs` for streamers that do not use the mock producer.
pub struct Drive<B: MeshBackend<Mesh = MockMesh>> {
    pub streamer: Streamer<B>,
    pub sink: MockSink,
    pub grids: Vec<DriveGrid>,
    pub views: Vec<ViewDesc>,
    pub frame: u64,
    pub validate: bool,
}

impl<B: MeshBackend<Mesh = MockMesh>> Drive<B> {
    pub fn new(streamer: Streamer<B>, seed: u64, residency: (u32, u32)) -> Self {
        Self {
            streamer,
            sink: MockSink::new(seed, residency),
            grids: Vec::new(),
            views: vec![primary_desc()],
            frame: 0,
            validate: true,
        }
    }

    /// Adds a grid with the description `desc` of the world `spec`.
    pub fn add(&mut self, grid: GridId, spec: WorldSpec, desc: GridDesc) {
        let world = spec.world();
        let snapshot = Arc::new(world.snapshot());
        self.streamer.add_grid(desc, &snapshot).expect("a new grid");
        self.grids.push(DriveGrid {
            spec,
            grid,
            world,
            snapshot,
            receipts: Vec::new(),
            views: Vec::new(),
        });
        self.grids.sort_by_key(|g| g.grid);
    }

    /// Sets the Primary camera of every grid.
    pub fn camera(&mut self, eye: DVec3, forward: DVec3, velocity: DVec3) {
        for g in &mut self.grids {
            let up = g.spec.up(eye);
            g.views = vec![grid_view(ViewId(0), eye, forward, velocity, up)];
        }
    }

    /// Applies edits to `grid`; the receipt goes into the next frame.
    pub fn edit(&mut self, grid: GridId, edits: &[CellEdit]) -> EditReceipt {
        let g = self
            .grids
            .iter_mut()
            .find(|g| g.grid == grid)
            .expect("a grid");
        let receipt = g.world.apply(edits);
        g.snapshot = Arc::new(g.world.snapshot());
        g.receipts.push(receipt.clone());
        receipt
    }

    /// One frame: update, validation, flush.
    pub fn step(&mut self) -> FrameReport {
        self.frame += 1;
        let clock = Harness::clock(self.frame);
        self.sink.clock_ms = clock;
        self.sink.strict = self.streamer.mode() != StreamMode::Settle;
        let grid_frames: Vec<GridFrame<'_>> = self
            .grids
            .iter()
            .map(|g| GridFrame {
                grid: g.grid,
                snapshot: &g.snapshot,
                receipts: &g.receipts,
                views: &g.views,
            })
            .collect();
        let frame = StreamFrame {
            frame: self.frame,
            clock_ms: clock,
            taa_cut: false,
            views: &self.views,
            grids: &grid_frames,
        };
        let report = self.streamer.update(&frame, &mut self.sink);
        drop(grid_frames);
        for g in &mut self.grids {
            g.receipts.clear();
        }
        if self.validate {
            if let Err(error) = self.streamer.validate() {
                panic!("frame {}: {error}", self.frame);
            }
            assert_eq!(self.sink.removed_while_drawn, 0, "frame {}", self.frame);
        }
        self.sink.flush();
        report
    }

    /// Steps until settled; the frames it took.
    pub fn settle(&mut self) -> u64 {
        let start = Instant::now();
        let first = self.frame;
        loop {
            let report = self.step();
            let frames = self.frame - first;
            if report.settled && frames >= 4 {
                return frames;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "not settled after 60 s ({frames} frames): {:?}",
                self.streamer.settle_blockers()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The sink's items of `grid`: key → (display, regular quads).
    pub fn held(&self, grid: GridId) -> Held {
        self.sink
            .items
            .values()
            .filter(|item| item.key.grid == grid)
            .map(|item| (item.key.lod, (item.display, item.mesh.regular)))
            .collect()
    }

    /// Removes every chunk and stops production.
    pub fn finish(mut self) -> MockSink {
        self.streamer.shutdown(&mut self.sink);
        self.sink
    }
}

/// A real-producer drive of the small cube world in `config`'s mode on `jobs`.
pub fn real_drive(
    config: StreamConfig,
    jobs: &JobSystem,
    backend: Arc<RealBackend>,
    seed: u64,
    residency: (u32, u32),
) -> Drive<RealBackend> {
    let streamer =
        Streamer::new(config, jobs.spawner(), backend, stream_tables()).expect("a streamer");
    let mut drive = Drive::new(streamer, seed, residency);
    let spec = WorldSpec::small();
    drive.add(GRID, spec, spec.desc(GRID));
    drive
}

/// A mock-producer drive of the small cube world in `config`'s mode.
fn mock_drive(config: StreamConfig, seed: u64) -> Drive<crate::mock::MockBackend> {
    let (producer, ctl) = MockProducer::new(seed, (0, 0));
    let streamer =
        Streamer::with_producer(config, Box::new(producer), stream_tables()).expect("a streamer");
    let mut drive = Drive::new(streamer, seed, (0, 0));
    let spec = WorldSpec::small();
    let desc = spec.desc(GRID);
    lock(&ctl).worlds.insert(GRID, (desc.roots, spec));
    drive.add(GRID, spec, desc);
    drive
}

/// A 3 × 3 × 3 dig centred on `cell`.
fn dig(cell: IVec3) -> Vec<CellEdit> {
    let mut out = Vec::new();
    for y in -1..=1 {
        for z in -1..=1 {
            for x in -1..=1 {
                out.push(CellEdit {
                    cell: cell + IVec3::new(x, y, z),
                    state: BlockStateId::AIR,
                });
            }
        }
    }
    out
}

/// The flight of the comparisons: a descent from 1.5 km to 30 m over the +Z face, a low pass
/// with digs below the eye, then a climb with a turn.
fn fly<B: MeshBackend<Mesh = MockMesh>>(drive: &mut Drive<B>, frames: u32) {
    let spec = WorldSpec::small();
    for i in 0..frames {
        let t = f64::from(i) / f64::from(frames);
        let (eye, forward, velocity) = if t < 0.4 {
            let s = t / 0.4;
            let height = 1500.0 * (1.0 - s) + 30.0 * s;
            let eye = spec.above(-300.0 + 300.0 * s, 100.0, height);
            (
                eye,
                DVec3::new(0.3, 0.2, -1.0),
                DVec3::new(30.0, 0.0, -150.0),
            )
        } else if t < 0.8 {
            let s = (t - 0.4) / 0.4;
            let eye = spec.above(400.0 * s, 100.0 + 200.0 * s, 30.0);
            (
                eye,
                DVec3::new(1.0, 0.5, -0.3),
                DVec3::new(120.0, 60.0, 0.0),
            )
        } else {
            let s = (t - 0.8) / 0.2;
            let eye = spec.above(400.0, 300.0, 30.0 + 600.0 * s);
            (
                eye,
                DVec3::new(-0.5 * s, 1.0, -0.4),
                DVec3::new(0.0, 0.0, 180.0),
            )
        };
        drive.camera(eye, forward, velocity);
        if i % 60 == 30 && (0.4..0.8).contains(&t) {
            let below = (eye - DVec3::new(0.0, 0.0, 31.0)).floor().as_ivec3();
            drive.edit(GRID, &dig(below));
        }
        drive.step();
    }
}

fn first_difference(a: &[Op], b: &[Op]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .or_else(|| (a.len() != b.len()).then(|| a.len().min(b.len())))
}

fn compare_with_the_mock(mode: StreamMode, frames: u32) {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "produce-compare");
    let mut mock = mock_drive(test_config(mode), 5);
    fly(&mut mock, frames);
    let backend = Arc::new(RealBackend::new());
    let mut real = real_drive(test_config(mode), &jobs, Arc::clone(&backend), 5, (0, 0));
    fly(&mut real, frames);
    let real_stats = *real.streamer.stats();
    let mock_stats = *mock.streamer.stats();
    let mock_log = mock.finish().log;
    let real_log = real.finish().log;
    let inserts = mock_log
        .iter()
        .filter(|op| matches!(op, Op::Insert(..)))
        .count();
    let groups = mock_log
        .iter()
        .filter(|op| matches!(op, Op::Group { .. }))
        .count();
    println!(
        "{mode:?}: {} sink commands ({inserts} inserts, {groups} edit groups) over {frames} \
         frames; real producer: {} builds ({} non-empty, {} void, {} dormant), {} prepares, \
         {} memory hits, {} transitions (mock {})",
        mock_log.len(),
        real_stats.completed,
        real_stats.non_empty,
        real_stats.void_job,
        real_stats.dormant,
        backend.calls.load(Ordering::Relaxed),
        real_stats.mem_hits,
        real_stats.transitions,
        mock_stats.transitions
    );
    assert!(
        inserts > 200 && groups >= 3,
        "{inserts} inserts, {groups} groups"
    );
    if let Some(i) = first_difference(&mock_log, &real_log) {
        let from = i.saturating_sub(3);
        panic!(
            "{mode:?}: command {i} differs\nmock: {:?}\nreal: {:?}",
            &mock_log[from..(i + 3).min(mock_log.len())],
            &real_log[from..(i + 3).min(real_log.len())]
        );
    }
    assert_eq!(real_stats.failed, 0);
    assert_eq!(real_stats.invariant_failures, 0);
    jobs.shutdown();
}

#[test]
fn inline_runs_match_the_analytic_mock_command_for_command() {
    compare_with_the_mock(StreamMode::Inline, 900);
}

#[test]
fn deterministic_runs_match_the_analytic_mock_command_for_command() {
    compare_with_the_mock(StreamMode::DETERMINISTIC, 900);
}

#[test]
fn deterministic_runs_on_real_threads_repeat_exactly() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "produce-repeat");
    let run = |seed| {
        let mut drive = real_drive(
            test_config(StreamMode::DETERMINISTIC),
            &jobs,
            Arc::new(RealBackend::new()),
            seed,
            (0, 3),
        );
        fly(&mut drive, 600);
        let stats = *drive.streamer.stats();
        assert_eq!(stats.invariant_failures, 0);
        assert_eq!(stats.walk_mismatches, 0);
        drive.finish().log
    };
    let a = run(9);
    let b = run(9);
    println!("deterministic repeat: {} sink commands, identical", a.len());
    assert_eq!(first_difference(&a, &b), None);
    jobs.shutdown();
}

#[test]
fn realtime_flight_validates_and_holds_the_predicted_meshes() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "produce-realtime");
    let backend = Arc::new(RealBackend::new());
    let mut drive = real_drive(
        test_config(StreamMode::Realtime),
        &jobs,
        Arc::clone(&backend),
        3,
        (0, 3),
    );
    let mut max_running = 0;
    let mut max_queued = 0;
    for i in 0..900 {
        let spec = WorldSpec::small();
        let s = f64::from(i) / 900.0;
        let wave = cp_core::det::sin(s * 6.0).abs();
        let eye = spec.above(-600.0 + 1200.0 * s, 0.0, 40.0 + 400.0 * wave);
        drive.camera(eye, DVec3::new(1.0, 0.1, -0.4), DVec3::new(80.0, 0.0, 0.0));
        let report = drive.step();
        max_running = max_running.max(report.running);
        max_queued = max_queued.max(report.queued);
        // The frame thread waits for nothing: give the workers real time between frames.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    drive.streamer.set_mode(StreamMode::Settle);
    let frames = drive.settle();
    let spec = WorldSpec::small();
    let snapshot = Arc::clone(&drive.grids[0].snapshot);
    let held = drive.held(GRID);
    let mut checked = 0;
    for (key, (_, regular)) in &held {
        let (_, summary) = summary_of(&snapshot, &spec, *key).expect("a held chunk has a mesh");
        assert_eq!(*regular, summary.regular_quads, "{key:?}");
        checked += 1;
    }
    let stats = *drive.streamer.stats();
    println!(
        "realtime flight: at most {max_running} running and {max_queued} queued requests; \
         settled in {frames} frames; {checked} held meshes as predicted; {} builds, {} \
         cancelled, {} stale, job p50 {:.2} ms p99 {:.2} ms (other agents may be building)",
        stats.completed, stats.cancelled, stats.stale, stats.job_ms_p50, stats.job_ms_p99
    );
    assert!(checked > 50);
    assert!(max_running <= 2, "bulk limit 2: {max_running} running");
    assert_eq!(stats.failed, 0);
    drive.finish();
    jobs.shutdown();
}

/// Fails `prepare` for every chunk at one position and panics for another.
struct FlakyBackend {
    inner: RealBackend,
    fail: LodKey,
    panic: LodKey,
}

impl MeshBackend for FlakyBackend {
    type Mesh = MockMesh;

    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<MockMesh, String> {
        if key.lod == self.fail {
            return Err("the flaky backend refuses this chunk".to_owned());
        }
        if key.lod == self.panic {
            panic!("the flaky backend panics for {key:?}");
        }
        self.inner.prepare(key, mesh)
    }

    fn bytes(mesh: &MockMesh) -> u64 {
        mesh.bytes
    }
}

/// What a sink holds of one grid: key → (display, regular quads).
pub type Held = BTreeMap<LodKey, (cp_stream::Display, u32)>;

/// Streams the roots of the small world with a backend that fails one root and panics for
/// another, for `frames` frames with validation; the failed builds, the meshed roots and what
/// the sink holds.
fn flaky_roots(frames: u32) -> (u64, Vec<LodKey>, Held) {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(3, 2), "produce-flaky");
    let spec = WorldSpec::small();
    // The roots with a mesh (the cube's surface crosses every one of the eight).
    let roots: Vec<LodKey> = spec.desc(GRID).roots.keys().collect();
    let meshed: Vec<LodKey> = roots
        .iter()
        .copied()
        .filter(|key| summary_of(&spec.world().snapshot(), &spec, *key).is_some())
        .collect();
    assert!(meshed.len() >= 2, "{meshed:?}");
    let backend = Arc::new(FlakyBackend {
        inner: RealBackend::new(),
        fail: meshed[0],
        panic: meshed[1],
    });
    let streamer = Streamer::new(
        // Results are due at a fixed frame even if no worker got CPU time. The frame clock
        // can then exercise the same back-off windows on every run.
        test_config(StreamMode::DETERMINISTIC),
        jobs.spawner(),
        backend,
        stream_tables(),
    )
    .expect("a streamer");
    let mut drive = Drive::new(streamer, 1, (0, 0));
    drive.add(GRID, spec, spec.desc(GRID));
    // Far away: only the roots are wanted.
    drive.camera(
        spec.above(0.0, 0.0, 30_000.0),
        DVec3::new(0.0, 0.0, -1.0),
        DVec3::ZERO,
    );
    for _ in 0..frames {
        drive.step();
    }
    let failed = drive.streamer.stats().failed;
    let held = drive.held(GRID);
    drive.finish();
    jobs.shutdown();
    (failed, meshed, held)
}

#[test]
fn failing_and_panicking_builds_are_contained() {
    // 50 frames stay within the first back-off (1 s of frame clock = 60 frames).
    let (failed, meshed, held) = flaky_roots(50);
    println!(
        "flaky backend: {failed} failed builds over 50 frames, {} of {} meshed roots held",
        held.len(),
        meshed.len()
    );
    assert_eq!(failed, 2, "one refused and one panicking build");
    assert!(!held.contains_key(&meshed[0]) && !held.contains_key(&meshed[1]));
    // The same producer still built the other meshed roots.
    for key in &meshed[2..] {
        assert!(held.contains_key(key), "{key:?} is not held");
    }
}

/// The frame thread retries failed builds after 1 s, doubling to 30 s (STREAMING.md §5.4), and
/// `validate()` holds in every frame meanwhile (`flaky_roots` validates each frame): a failed
/// chunk the cut shows stays void until its rebuild is shown, in the flush that applies it.
#[test]
fn failed_builds_are_retried_after_their_back_off() {
    let (failed, meshed, held) = flaky_roots(200);
    println!("flaky backend: {failed} failed builds over 200 frames");
    assert!(failed >= 4, "{failed}");
    assert!(!held.contains_key(&meshed[0]) && !held.contains_key(&meshed[1]));
}

#[test]
fn a_regrown_grid_id_is_served_nothing_of_the_removed_world() {
    // Revisions restart at 0 in every world, and the memory and class caches are keyed by
    // (chunk, revision). After remove_grid and add_grid of the same id with another world,
    // nothing cached or in flight for the removed world may reach the new one (§3.8
    // `forget_grid`). The removed world is shapeless (no quick classes), so its air chunks
    // went through jobs and the class cache.
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "produce-regrow");
    let backend = Arc::new(RealBackend::new());
    let streamer = Streamer::new(
        test_config(StreamMode::Settle),
        jobs.spawner(),
        backend,
        stream_tables(),
    )
    .expect("a streamer");
    let mut drive = Drive::new(streamer, 4, (0, 0));
    let old = WorldSpec {
        half: 700,
        declare_shape: false,
        ..WorldSpec::small()
    };
    let new = WorldSpec::small();
    drive.add(GRID, old, old.desc(GRID));
    let forward = DVec3::new(1.0, 0.3, -0.5);
    for height in [40.0, 300.0, 900.0, 2500.0] {
        drive.camera(old.above(50.0, 20.0, height), forward, DVec3::ZERO);
        drive.settle();
    }
    drive.streamer.remove_grid(GRID, &mut drive.sink);
    drive.grids.retain(|g| g.grid != GRID);
    assert!(drive.sink.items.is_empty());
    drive.add(GRID, new, new.desc(GRID));
    for height in [2500.0, 900.0, 300.0, 40.0] {
        drive.camera(new.above(50.0, 20.0, height), forward, DVec3::ZERO);
        drive.settle();
    }
    let snapshot = Arc::clone(&drive.grids[0].snapshot);
    let held = drive.held(GRID);
    let foreign: Vec<LodKey> = held
        .iter()
        .filter(|(key, (_, regular))| {
            summary_of(&snapshot, &new, **key).map_or(0, |(_, s)| s.regular_quads) != *regular
        })
        .map(|(key, _)| *key)
        .collect();
    // Void cut leaves that the new world meshes (a class-cache answer of the old world).
    let wrongly_void: Vec<LodKey> = drive
        .streamer
        .cut(GRID)
        .iter()
        .filter(|leaf| leaf.void && summary_of(&snapshot, &new, leaf.key).is_some())
        .map(|leaf| leaf.key)
        .collect();
    let stats = *drive.streamer.stats();
    println!(
        "re-added grid on the real producer: {} held meshes, {} of the removed world, {} cut \
         leaves void although the new world meshes them; {} memory hits",
        held.len(),
        foreign.len(),
        wrongly_void.len(),
        stats.mem_hits
    );
    assert!(held.len() > 50);
    assert!(
        foreign.is_empty(),
        "meshes of the removed world: {foreign:?}"
    );
    assert!(
        wrongly_void.is_empty(),
        "void from the removed world: {wrongly_void:?}"
    );
    drive.finish();
    jobs.shutdown();
}
