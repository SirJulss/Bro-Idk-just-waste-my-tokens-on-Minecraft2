//! Base-chunk pins and per-thread read statistics (STREAMING.md §3.2, §7.11).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cp_core::coords::LodKey;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::{
    BasePin, BaseSource, Cancelled, CellEdit, GeneratorIdentity, NodeClass, ReadStats, VoxelWorld,
    WorldConfig, take_thread_read_stats,
};

use crate::common::{
    AIR, CountingBase, FnBase, PLANK, STONE, base_chunk, fill_with, identity, tables,
};

/// Two states in a checkerboard: no chunk is uniform, each one takes about 4 KiB.
fn checker(_level: u8, cell: IVec3) -> BlockStateId {
    if (cell.x ^ cell.y ^ cell.z) & 1 == 0 {
        STONE
    } else {
        AIR
    }
}

type Checker = CountingBase<FnBase<fn(u8, IVec3) -> BlockStateId>>;

fn checker_world(cache_bytes: usize) -> (VoxelWorld, Arc<Checker>) {
    let base = Arc::new(CountingBase::new(
        FnBase::new("test:checker", checker as fn(u8, IVec3) -> BlockStateId),
        Duration::ZERO,
    ));
    let config = WorldConfig {
        top_level: 4,
        cache_bytes,
    };
    (VoxelWorld::new(base.clone(), tables(), config), base)
}

fn never() -> bool {
    false
}

/// Only pinned chunks may exceed the budget.
fn assert_budget(world: &VoxelWorld) {
    let usage = world.cache_usage();
    assert!(
        usage.bytes <= usage.budget || usage.bytes == usage.pinned_bytes,
        "{usage:?}"
    );
}

#[test]
fn pins_survive_lru_pressure_and_become_evictable_when_dropped() {
    let (world, base) = checker_world(1 << 20);
    let snapshot = world.snapshot();
    let row = |y: i32, count: i32| -> Vec<LodKey> {
        (0..count)
            .map(|x| LodKey::lod0(IVec3::new(x, y, 0)))
            .collect()
    };
    let _ = take_thread_read_stats();
    // 64 pins (about a quarter of the budget), then 10,000 other chunks through the cache.
    let pinned = row(0, 64);
    let pins: Vec<BasePin> = pinned
        .iter()
        .map(|&key| snapshot.try_pin(key, &never).expect("never cancelled"))
        .collect();
    let per_chunk = pins[0].chunk().memory_bytes();
    assert!(per_chunk > 4096, "{per_chunk} bytes per checker chunk");
    for (pin, &key) in pins.iter().zip(&pinned) {
        assert_eq!(pin.key(), key);
        assert_eq!(pin.chunk().memory_bytes(), per_chunk);
    }
    let reads = take_thread_read_stats();
    assert_eq!((reads.hits, reads.generated, reads.waited), (0, 64, 0));
    let fills = base.fills();
    for i in 0..10_000 {
        let key = LodKey::lod0(IVec3::new(i % 100, 1 + i / 100, 0));
        let _ = snapshot.sample(key);
        assert_budget(&world);
        if i % 1000 == 999 {
            for (pin, &key) in pins.iter().zip(&pinned) {
                assert!(Arc::ptr_eq(&snapshot.sample(key), pin.chunk()), "{key:?}");
            }
        }
    }
    assert_eq!(
        base.fills(),
        fills + 10_000,
        "no pinned chunk was generated again"
    );
    let usage = world.cache_usage();
    assert_eq!(usage.pinned_chunks, 64);
    assert_eq!(usage.pinned_bytes, 64 * per_chunk);
    assert!(usage.bytes <= usage.budget, "{usage:?}");
    assert!(
        usage.chunks > 64 && usage.chunks * per_chunk <= usage.budget,
        "{usage:?}"
    );
    let _ = take_thread_read_stats();
    for &key in &pinned {
        let _ = snapshot.sample(key);
    }
    assert_eq!(
        take_thread_read_stats(),
        ReadStats {
            hits: 64,
            ..ReadStats::default()
        }
    );

    // Pins beyond the budget: everything unpinned leaves, and only pinned bytes exceed it.
    let more = row(200, 300);
    let more_pins: Vec<BasePin> = more
        .iter()
        .map(|&key| snapshot.try_pin(key, &never).expect("never cancelled"))
        .collect();
    let usage = world.cache_usage();
    assert_eq!(usage.pinned_chunks, 364);
    assert!(usage.pinned_bytes > usage.budget, "{usage:?}");
    assert_eq!((usage.bytes, usage.chunks), (usage.pinned_bytes, 364));
    // A new chunk is evicted at once and generated again on its next read.
    let fresh = LodKey::lod0(IVec3::new(0, 300, 0));
    let fills = base.fills();
    let _ = snapshot.sample(fresh);
    let _ = snapshot.sample(fresh);
    assert_eq!(base.fills(), fills + 2);
    assert_eq!(world.cache_usage().chunks, 364);

    // Dropped pins are evictable: the budget holds at once, and new chunks push them out.
    drop(pins);
    drop(more_pins);
    let usage = world.cache_usage();
    assert_eq!((usage.pinned_chunks, usage.pinned_bytes), (0, 0));
    assert!(usage.bytes <= usage.budget, "{usage:?}");
    for i in 0..1000 {
        let _ = snapshot.sample(LodKey::lod0(IVec3::new(i, 400, 0)));
        assert_budget(&world);
    }
    let fills = base.fills();
    for &key in &pinned {
        let _ = snapshot.sample(key);
    }
    assert_eq!(
        base.fills(),
        fills + 64,
        "the formerly pinned chunks were evicted"
    );
}

#[test]
fn pins_nest_follow_the_base_chunk_and_respect_cancel() {
    let (mut world, base) = checker_world(128 << 20);
    let snapshot = world.snapshot();
    let key = LodKey::lod0(IVec3::new(-3, 2, 7));
    // A cancelled pin pins nothing.
    assert_eq!(snapshot.try_pin(key, &|| true).unwrap_err(), Cancelled);
    let usage = world.cache_usage();
    assert_eq!((usage.chunks, usage.pinned_chunks), (0, 0));
    // Two pins of one key, from two snapshots, share the cached chunk.
    let first = snapshot.try_pin(key, &never).expect("never cancelled");
    let second = world
        .snapshot()
        .try_pin(key, &never)
        .expect("never cancelled");
    assert!(Arc::ptr_eq(first.chunk(), second.chunk()));
    assert_eq!(**first.chunk(), base_chunk(&base.inner, key));
    assert_eq!(world.cache_usage().pinned_chunks, 1);
    assert!(format!("{first:?}").contains("BasePin"));
    drop(first);
    assert_eq!(
        world.cache_usage().pinned_chunks,
        1,
        "the second pin holds it"
    );
    // A pin moves to another thread and is released there.
    std::thread::spawn(move || drop(second))
        .join()
        .expect("no panic");
    assert_eq!(world.cache_usage().pinned_chunks, 0);
    assert_eq!(base.fills(), 2, "the cancelled fill and one generation");

    // An edited key pins its base chunk; the composite is the snapshot's business.
    let edited = LodKey::lod0(IVec3::new(5, 5, 5));
    world.apply(&[CellEdit {
        cell: IVec3::new(160, 160, 160),
        state: PLANK,
    }]);
    let snapshot = world.snapshot();
    let pin = snapshot.try_pin(edited, &never).expect("never cancelled");
    assert_eq!(**pin.chunk(), base_chunk(&base.inner, edited));
    assert_ne!(*snapshot.sample(edited), **pin.chunk());
    assert_eq!(snapshot.classify(edited), NodeClass::Mixed);
    drop(pin);
    assert_eq!(world.cache_usage().pinned_chunks, 0);
}

/// A base whose fills wait until `release` is set, after announcing themselves in `entered`.
struct GatedBase {
    identity: GeneratorIdentity,
    entered: AtomicBool,
    release: AtomicBool,
}

impl BaseSource for GatedBase {
    fn identity(&self) -> &GeneratorIdentity {
        &self.identity
    }

    fn fill(
        &self,
        level: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        self.entered.store(true, Ordering::SeqCst);
        wait_until(|| self.release.load(Ordering::SeqCst));
        fill_with(level, region, out, cancel, checker)
    }

    fn classify(&self, _key: LodKey) -> NodeClass {
        NodeClass::Mixed
    }

    fn subtree_empty(&self, _key: LodKey) -> bool {
        false
    }
}

fn wait_until(condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for the other thread"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn read_stats_count_leader_and_waiter_on_two_threads_and_reset() {
    let base = Arc::new(GatedBase {
        identity: identity("test:gated"),
        entered: AtomicBool::new(false),
        release: AtomicBool::new(false),
    });
    let world = VoxelWorld::new(base.clone(), tables(), WorldConfig::default());
    let snapshot = world.snapshot();
    let key = LodKey::lod0(IVec3::new(3, 1, -2));
    let _ = take_thread_read_stats();
    // Each thread: its stats after the blocked read, after one more read, after nothing.
    let (leader, waiter) = std::thread::scope(|scope| {
        let leader = scope.spawn(|| {
            let first = snapshot.sample(key);
            let blocked = take_thread_read_stats();
            let again = snapshot.sample(key);
            assert!(Arc::ptr_eq(&first, &again));
            (blocked, take_thread_read_stats(), take_thread_read_stats())
        });
        // The leader is generating: its pending entry exists, so the next read waits. Its
        // cancel callback runs only while it waits, and releases the leader.
        wait_until(|| base.entered.load(Ordering::SeqCst));
        let waiter = scope.spawn(|| {
            let release = || {
                base.release.store(true, Ordering::SeqCst);
                false
            };
            let _ = snapshot.try_sample(key, &release).expect("not cancelled");
            let blocked = take_thread_read_stats();
            let _ = snapshot.sample(key);
            (blocked, take_thread_read_stats(), take_thread_read_stats())
        });
        (
            leader.join().expect("leader"),
            waiter.join().expect("waiter"),
        )
    });
    let hit = ReadStats {
        hits: 1,
        ..ReadStats::default()
    };
    let (blocked, again, after) = leader;
    assert_eq!((blocked.hits, blocked.generated, blocked.waited), (0, 1, 0));
    assert!(blocked.blocked_ns > 0, "{blocked:?}");
    assert_eq!((again, after), (hit, ReadStats::default()));
    let (blocked, again, after) = waiter;
    assert_eq!((blocked.hits, blocked.generated, blocked.waited), (0, 0, 1));
    assert!(blocked.blocked_ns > 0, "{blocked:?}");
    assert_eq!((again, after), (hit, ReadStats::default()));
    // The reads of the other threads are not this thread's.
    assert_eq!(take_thread_read_stats(), ReadStats::default());
    let usage = world.cache_usage();
    assert_eq!((usage.hits, usage.misses, usage.chunks), (2, 2, 1));
}

#[test]
fn read_stats_follow_the_reads_of_this_thread() {
    let (world, _) = checker_world(128 << 20);
    let snapshot = world.snapshot();
    let _ = take_thread_read_stats();
    let keys: Vec<LodKey> = (0..5).map(|x| LodKey::lod0(IVec3::new(x, 0, 0))).collect();
    for &key in &keys {
        let _ = snapshot.sample(key);
    }
    let generated = take_thread_read_stats();
    assert_eq!(
        (generated.hits, generated.generated, generated.waited),
        (0, 5, 0)
    );
    assert!(generated.blocked_ns > 0);
    // Hits: samples, a level-0 query and a pin of a cached chunk.
    for &key in &keys {
        let _ = snapshot.sample(key);
    }
    let _ = snapshot.cell_state(IVec3::new(40, 3, 3));
    let pin = snapshot.try_pin(keys[0], &never).expect("never cancelled");
    let hits = take_thread_read_stats();
    assert_eq!(
        hits,
        ReadStats {
            hits: 7,
            ..ReadStats::default()
        }
    );
    // A pin of a missing chunk generates it; padded samples fill directly and do not count.
    let other = snapshot
        .try_pin(LodKey::lod0(IVec3::new(9, 9, 9)), &never)
        .expect("never cancelled");
    let _ = snapshot.sample_padded(LodKey::lod0(IVec3::new(20, 0, 0)));
    let reads = take_thread_read_stats();
    assert_eq!((reads.hits, reads.generated, reads.waited), (0, 1, 0));
    assert_eq!(take_thread_read_stats(), ReadStats::default());
    drop((pin, other));
    let usage = world.cache_usage();
    assert_eq!((usage.hits, usage.misses, usage.pinned_chunks), (7, 6, 0));
}
