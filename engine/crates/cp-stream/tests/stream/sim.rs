//! WP-E: simulation residency (STREAMING.md §3.6, §7.11; gate A15). On the hills plane an
//! anchor of 2,048 level-0 chunks is pinned by at most two Streaming pumps; afterwards a reader
//! thread over 64 columns of the box generates nothing (without the prefetch it does); the pins
//! go with the anchor. On a world with a declared shape, quick-Empty chunks are skipped and an
//! anchor over its limit reports the truncation.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use cp_core::block::{BlockFlags, LodClass, LodInfo};
use cp_core::ids::{BlockStateId, BodyId, GridId};
use cp_core::math::{IAabb, IVec3};
use cp_jobs::{JobSystem, WorkerPolicy};
use cp_stream::{AnchorDesc, AnchorId, SimResidency};
use cp_voxel::{ReadStats, VoxelSnapshot, VoxelTables, VoxelWorld, WorldConfig};
use cp_worldgen::{HillsConfig, HillsSource, PaletteKeys, TerrainPalette};

use crate::mock::WorldSpec;

const HILLS: GridId = GridId::Body(BodyId(5));

/// The persistent keys of the test registry of cp-worldgen's tests, sorted.
const KEYS: [&str; 19] = [
    "test:air",
    "test:clay",
    "test:dirt",
    "test:grass",
    "test:gravel",
    "test:leaves",
    "test:leaves_birch",
    "test:leaves_cherry",
    "test:leaves_spruce",
    "test:limestone",
    "test:log",
    "test:log_birch",
    "test:log_cherry",
    "test:log_spruce",
    "test:sand",
    "test:slate",
    "test:snow",
    "test:stone",
    "test:water",
];

/// The hills plane of the E2 scenes on the test registry, and its source.
fn hills(seed: u64) -> (VoxelWorld, Arc<HillsSource>) {
    let flags: Vec<BlockFlags> = KEYS
        .iter()
        .map(|key| match *key {
            "test:air" => BlockFlags::empty(),
            "test:water" => BlockFlags::FLUID,
            k if k.starts_with("test:leaves") => BlockFlags::SOLID | BlockFlags::CUTOUT,
            k if k.starts_with("test:log") => {
                BlockFlags::SOLID | BlockFlags::OPAQUE | BlockFlags::STRUCTURAL
            }
            _ => BlockFlags::SOLID | BlockFlags::OPAQUE,
        })
        .collect();
    let roles = PaletteKeys {
        keys: [
            "test:grass",
            "test:dirt",
            "test:stone",
            "test:sand",
            "test:gravel",
            "test:snow",
            "test:water",
            "test:log",
            "test:leaves",
            "test:log_birch",
            "test:leaves_birch",
            "test:log_spruce",
            "test:leaves_spruce",
            "test:log_cherry",
            "test:leaves_cherry",
            "test:clay",
            "test:slate",
            "test:limestone",
        ],
    };
    let palette = TerrainPalette::resolve(&roles, |key| {
        KEYS.iter()
            .position(|&k| k == key)
            .map(|i| BlockStateId(i as u32))
    })
    .expect("every palette key");
    let source = Arc::new(
        HillsSource::new(seed, HillsConfig::default(), palette, &flags).expect("valid hills"),
    );
    let lod: Vec<LodInfo> = KEYS
        .iter()
        .enumerate()
        .map(|(i, key)| LodInfo {
            class: match *key {
                "test:air" => LodClass::Empty,
                "test:water" => LodClass::Fluid,
                _ => LodClass::Solid,
            },
            proxy: BlockStateId(i as u32),
        })
        .collect();
    let world = VoxelWorld::new(
        Arc::clone(&source) as Arc<dyn cp_voxel::BaseSource>,
        VoxelTables::new(Arc::from(flags), Arc::from(lod)),
        WorldConfig::default(),
    );
    (world, source)
}

/// A box of 16 × 8 × 16 level-0 chunks around the ground at the origin.
fn anchor_box(source: &HillsSource) -> IAabb {
    let cy = source.ground_top(0, 0) >> 5;
    IAabb::new(IVec3::new(-8, cy - 4, -8), IVec3::new(8, cy + 4, 8))
}

/// Reads every cell of 64 columns inside `chunks` on a new thread; its base-cache reads.
fn read_columns(snapshot: &Arc<VoxelSnapshot>, chunks: IAabb) -> ReadStats {
    let snapshot = Arc::clone(snapshot);
    std::thread::spawn(move || {
        let _ = cp_voxel::take_thread_read_stats();
        let (y0, y1) = (chunks.min.y * 32, chunks.max.y * 32);
        for i in 0..8 {
            for j in 0..8 {
                let x = chunks.min.x * 32 + 5 + 64 * i;
                let z = chunks.min.z * 32 + 9 + 64 * j;
                for y in y0..y1 {
                    let _ = snapshot.cell_state(IVec3::new(x, y, z));
                }
            }
        }
        cp_voxel::take_thread_read_stats()
    })
    .join()
    .expect("the reader")
}

/// Updates `residency` until anchor `id` has nothing pending; the time it took.
fn pin_all(
    residency: &mut SimResidency,
    grid: GridId,
    snapshot: &Arc<VoxelSnapshot>,
    id: AnchorId,
    timeout: Duration,
) -> Duration {
    let start = Instant::now();
    loop {
        residency.update(&[(grid, snapshot)]);
        let status = residency.status(id).expect("the anchor");
        if status.pending == 0 {
            return start.elapsed();
        }
        assert!(
            start.elapsed() < timeout,
            "{status:?} after {:?}",
            start.elapsed()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn an_anchor_of_2048_chunks_is_pinned_and_its_reads_never_generate() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 3), "sim-anchor");
    let (world, source) = hills(7);
    let snapshot = Arc::new(world.snapshot());
    let chunks = anchor_box(&source);
    let mut residency = SimResidency::new(jobs.spawner(), 2048);
    let id = AnchorId(1);
    residency.set_anchor(AnchorDesc {
        id,
        grid: HILLS,
        chunks,
        priority: 0,
    });
    let took = pin_all(
        &mut residency,
        HILLS,
        &snapshot,
        id,
        Duration::from_secs(120),
    );
    let status = residency.status(id).expect("the anchor");
    let usage = snapshot.cache_usage();
    let reads = read_columns(&snapshot, chunks);
    residency.record_reads(reads);
    let stats = residency.stats();
    // The same reads on a world nobody prefetched.
    let (cold_world, _) = hills(7);
    let cold = read_columns(&Arc::new(cold_world.snapshot()), chunks);
    println!(
        "sim residency: {} chunks pinned by 2 pumps in {took:?} ({:.0} chunks/s; {} pinned, \
         {:.1} MB); reader over 64 columns: {} hits, {} generated, {} waited; without the \
         prefetch {} generated in {:.1} ms (other agents may be building)",
        status.pinned,
        f64::from(status.pinned) / took.as_secs_f64(),
        usage.pinned_chunks,
        usage.pinned_bytes as f64 / 1e6,
        reads.hits,
        reads.generated,
        reads.waited,
        cold.generated,
        cold.blocked_ns as f64 / 1e6
    );
    assert_eq!(status.wanted, 2048);
    assert_eq!(status.pinned, 2048);
    assert!(!status.truncated);
    assert_eq!(usage.pinned_chunks, 2048);
    assert_eq!((reads.generated, reads.waited), (0, 0));
    assert_eq!(reads.hits, 64 * 256);
    assert_eq!(stats.generated_last, 0);
    assert!(stats.prefetched >= 2048);
    assert!(cold.generated > 0);
    // Gate A15: within 2 s on the baseline (release, idle machine). Debug builds and a busy
    // machine get room; the measurement is printed above.
    let limit = if cfg!(debug_assertions) { 20.0 } else { 2.0 };
    assert!(took.as_secs_f64() <= limit, "{took:?}");
    // The pins go with the anchor.
    residency.remove_anchor(id);
    assert_eq!(snapshot.cache_usage().pinned_chunks, 0);
    assert_eq!(residency.stats().pinned, 0);
    drop(residency);
    jobs.shutdown();
}

#[test]
fn quick_empty_chunks_are_skipped_and_truncation_is_reported() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(3, 2), "sim-skip");
    let spec = WorldSpec::small();
    let world = spec.world();
    let snapshot = Arc::new(world.snapshot());
    let grid = GridId::Body(BodyId(6));
    // Around the +Z face (at z = 1011): five of the eight layers lie above the hull.
    let top = (spec.centre.z + spec.half) >> 5;
    let chunks = IAabb::new(IVec3::new(-4, -4, top - 2), IVec3::new(4, 4, top + 6));
    let mut residency = SimResidency::new(jobs.spawner(), 2048);
    residency.set_anchor(AnchorDesc {
        id: AnchorId(1),
        grid,
        chunks,
        priority: 0,
    });
    pin_all(
        &mut residency,
        grid,
        &snapshot,
        AnchorId(1),
        Duration::from_secs(60),
    );
    let full = residency.status(AnchorId(1)).expect("the anchor");
    assert_eq!(full.skipped_empty, 5 * 64);
    assert_eq!(full.wanted, 3 * 64);
    assert!(!full.truncated);
    // The same box with room for 100 chunks only.
    let mut small = SimResidency::new(jobs.spawner(), 100);
    small.set_anchor(AnchorDesc {
        id: AnchorId(2),
        grid,
        chunks,
        priority: 0,
    });
    pin_all(
        &mut small,
        grid,
        &snapshot,
        AnchorId(2),
        Duration::from_secs(60),
    );
    let truncated = small.status(AnchorId(2)).expect("the anchor");
    println!("skipping: {full:?}; limited to 100: {truncated:?}");
    assert_eq!((truncated.wanted, truncated.pinned), (100, 100));
    assert!(truncated.truncated);
    assert_eq!(truncated.skipped_empty, 5 * 64);
    drop(small);
    drop(residency);
    jobs.shutdown();
}

#[test]
fn pins_follow_moving_and_overlapping_anchors() {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(3, 2), "sim-move");
    let spec = WorldSpec::small();
    let world = spec.world();
    let snapshot = Arc::new(world.snapshot());
    let grid = GridId::Body(BodyId(8));
    let top = (spec.centre.z + spec.half) >> 5;
    let at = |x: i32| IAabb::new(IVec3::new(x, 0, top - 2), IVec3::new(x + 4, 4, top + 1));
    let mut residency = SimResidency::new(jobs.spawner(), 2048);
    residency.set_anchor(AnchorDesc {
        id: AnchorId(1),
        grid,
        chunks: at(0),
        priority: 1,
    });
    residency.set_anchor(AnchorDesc {
        id: AnchorId(2),
        grid,
        chunks: at(2),
        priority: 0,
    });
    pin_all(
        &mut residency,
        grid,
        &snapshot,
        AnchorId(1),
        Duration::from_secs(60),
    );
    pin_all(
        &mut residency,
        grid,
        &snapshot,
        AnchorId(2),
        Duration::from_secs(60),
    );
    // Two 4 × 4 × 3 boxes overlapping in 2 × 4 × 3 chunks.
    assert_eq!(residency.stats().pinned, 48 + 48 - 24);
    assert_eq!(snapshot.cache_usage().pinned_chunks, 72);
    residency.remove_anchor(AnchorId(1));
    assert_eq!(residency.stats().pinned, 48, "the shared chunks stay");
    // The second anchor moves on: its old chunks go, the new ones come.
    residency.set_anchor(AnchorDesc {
        id: AnchorId(2),
        grid,
        chunks: at(10),
        priority: 0,
    });
    pin_all(
        &mut residency,
        grid,
        &snapshot,
        AnchorId(2),
        Duration::from_secs(60),
    );
    assert_eq!(residency.stats().pinned, 48);
    assert_eq!(snapshot.cache_usage().pinned_chunks, 48);
    drop(residency);
    assert_eq!(
        snapshot.cache_usage().pinned_chunks,
        0,
        "dropping releases every pin"
    );
    jobs.shutdown();
}
