//! WP-E: the pumps on a real job system (STREAMING.md §7.7). A streamer in Realtime mode keeps
//! its Streaming jobs within `bulk_limit + 2` tokens (plus the brief hand-over of a token to its
//! successor) and never runs more requests than bulk slots; in Settle mode the tokens are
//! Interactive and use every worker; a flight that cancels requests keeps working.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cp_core::coords::ChunkKey;
use cp_core::math::DVec3;
use cp_jobs::{JobClass, JobSystem, WorkerPolicy};
use cp_mesh::ChunkMesh;
use cp_stream::{MeshBackend, StreamMode, Streamer};

use crate::mock::{GRID, MockMesh, WorldSpec, stream_tables, test_config};
use crate::produce::{Drive, RealBackend};

/// [`RealBackend`] that takes `delay` per prepare and counts how many prepares run at once.
struct TimedBackend {
    inner: RealBackend,
    delay: Duration,
    current: AtomicU32,
    max: AtomicU32,
    calls: AtomicU64,
}

impl TimedBackend {
    fn new(delay: Duration) -> Self {
        Self {
            inner: RealBackend::new(),
            delay,
            current: AtomicU32::new(0),
            max: AtomicU32::new(0),
            calls: AtomicU64::new(0),
        }
    }
}

impl MeshBackend for TimedBackend {
    type Mesh = MockMesh;

    fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<MockMesh, String> {
        let now = self.current.fetch_add(1, Ordering::AcqRel) + 1;
        self.max.fetch_max(now, Ordering::AcqRel);
        std::thread::sleep(self.delay);
        self.current.fetch_sub(1, Ordering::AcqRel);
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.inner.prepare(key, mesh)
    }

    fn bytes(mesh: &MockMesh) -> u64 {
        mesh.bytes
    }
}

fn drive(jobs: &JobSystem, mode: StreamMode, backend: Arc<TimedBackend>) -> Drive<TimedBackend> {
    let streamer = Streamer::new(test_config(mode), jobs.spawner(), backend, stream_tables())
        .expect("a streamer");
    let mut drive = Drive::new(streamer, 7, (0, 2));
    let spec = WorldSpec::small();
    drive.add(GRID, spec, spec.desc(GRID));
    drive
}

#[test]
fn realtime_tokens_stay_within_the_bulk_limit() {
    // Six workers, two bulk slots: T = 4 tokens.
    let jobs = JobSystem::with_policy(WorkerPolicy::new(6, 2), "pump-realtime");
    let backend = Arc::new(TimedBackend::new(Duration::from_micros(400)));
    let mut drive = drive(&jobs, StreamMode::Realtime, Arc::clone(&backend));
    let spec = WorldSpec::small();
    let mut most_jobs = 0;
    let mut most_running = 0;
    let mut cancelled_frames = 0;
    let start = Instant::now();
    for (frame, i) in (0..600).cycle().enumerate() {
        // Run at least one full sweep. Keep moving if the workers need more time.
        let s = f64::from(i) / 600.0;
        let eye = spec.above(-800.0 + 1600.0 * s, -300.0 + 600.0 * s, 25.0);
        drive.camera(
            eye,
            DVec3::new(1.0, 0.4, -0.3),
            DVec3::new(160.0, 60.0, 0.0),
        );
        let report = drive.step();
        let stats = jobs.stats();
        let streaming = stats.queued_by_class[JobClass::Streaming.index()] + stats.running;
        most_jobs = most_jobs.max(streaming);
        most_running = most_running.max(report.running);
        if report.queued > 0 && drive.streamer.stats().cancelled > 0 {
            cancelled_frames += 1;
        }
        if frame >= 599 {
            let completed = drive.streamer.stats().completed;
            if completed > 100 && cancelled_frames > 0 {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "after 60 s: {completed} completed builds, {cancelled_frames} frames with cancellations"
            );
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let elapsed = start.elapsed();
    let stats = *drive.streamer.stats();
    println!(
        "realtime pumps (6 workers, bulk 2): at most {most_jobs} Streaming jobs in cp-jobs \
         (T = 4, +2 hand-over), at most {most_running} requests running, {} prepares at most \
         {} at once; {} builds, {} cancelled in {elapsed:?} (other agents may be building)",
        backend.calls.load(Ordering::Relaxed),
        backend.max.load(Ordering::Relaxed),
        stats.completed,
        stats.cancelled
    );
    assert!(most_jobs <= 4 + 2, "{most_jobs} Streaming jobs");
    assert!(most_running <= 2, "{most_running} requests running");
    assert!(backend.max.load(Ordering::Relaxed) <= 2);
    assert!(stats.completed > 100);
    assert!(
        stats.cancelled > 0 && cancelled_frames > 0,
        "the sweep cancels requests"
    );
    assert_eq!(stats.failed, 0);
    drive.finish();
    jobs.shutdown();
}

#[test]
fn settle_tokens_use_every_worker() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 1), "pump-settle");
    let backend = Arc::new(TimedBackend::new(Duration::from_millis(1)));
    let mut drive = drive(&jobs, StreamMode::Settle, Arc::clone(&backend));
    let spec = WorldSpec::small();
    drive.camera(
        spec.above(50.0, 20.0, 10.0),
        DVec3::new(1.0, 0.0, -0.5),
        DVec3::ZERO,
    );
    let start = Instant::now();
    let frames = drive.settle();
    let max = backend.max.load(Ordering::Relaxed);
    println!(
        "settle (4 workers, bulk 1): settled after {frames} frames and {:?}, {} prepares, at \
         most {max} at once",
        start.elapsed(),
        backend.calls.load(Ordering::Relaxed)
    );
    assert!(
        max >= 2,
        "Interactive tokens are not held back by the bulk limit ({max})"
    );
    drive.finish();
    jobs.shutdown();
}
