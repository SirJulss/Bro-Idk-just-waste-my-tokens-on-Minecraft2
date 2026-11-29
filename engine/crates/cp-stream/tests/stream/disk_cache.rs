//! WP-E: the disk mesh cache (STREAMING.md §5.6, §7.9; gate A14). A second Deterministic run
//! of the same flight is served from the disk and gives the same sink commands as the first;
//! the records sit under the key layout of the contract, computed here independently of the
//! crate; levels below 3 and grids without a salt never write; corrupt values and keys that
//! differ in one byte are misses, and the fresh builds replace corrupt records.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cp_core::coords::LodKey;
use cp_core::math::DVec3;
use cp_jobs::{JobSystem, WorkerPolicy};
use cp_save::{PackConfig, PackStore};
use cp_stream::{DiskCacheConfig, StreamConfig, StreamMode, StreamStats, Streamer};
use cp_voxel::VoxelSnapshot;

use crate::mock::{GRID, Op, WorldSpec, stream_tables, test_config};
use crate::produce::{Drive, RealBackend};

/// A unique directory under the system's temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("cp-stream-disk-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The disk key of STREAMING.md §5.6, written from the contract's table.
fn contract_key(snapshot: &VoxelSnapshot, salt: u64, key: LodKey) -> Vec<u8> {
    let tables = stream_tables();
    let stamp = snapshot.apron_stamp(key, |state| &*tables.state_keys[state.index()]);
    let mut out = Vec::with_capacity(64);
    out.extend(snapshot.base().identity().stable_hash().to_le_bytes());
    out.extend(salt.to_le_bytes());
    out.extend([key.level, 0, 0, 0]);
    for c in [key.pos.x, key.pos.y, key.pos.z] {
        out.extend(c.to_le_bytes());
    }
    out.extend(tables.content_hash.to_le_bytes());
    out.extend(cp_mesh::MESH_FORMAT_VERSION.to_le_bytes());
    out.extend(cp_mesh::MESHER_VERSION.to_le_bytes());
    out.extend(cp_voxel::APRON_STAMP_VERSION.to_le_bytes());
    out.extend(cp_mesh::MESH_CODEC_VERSION.to_le_bytes());
    out.extend(stamp.to_le_bytes());
    assert_eq!(out.len(), 64);
    out
}

/// What one run left behind.
struct Run {
    log: Vec<Op>,
    stats: StreamStats,
    snapshot: Arc<VoxelSnapshot>,
}

/// A Deterministic descent with the disk cache in `dir` and the grid salt `salt`.
fn run(dir: &Path, salt: Option<u64>) -> Run {
    let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "disk-run");
    let config = StreamConfig {
        disk: Some(DiskCacheConfig {
            pack_bytes: 1 << 20,
            budget_bytes: 64 << 20,
            ..DiskCacheConfig::new(dir.to_path_buf())
        }),
        ..test_config(StreamMode::DETERMINISTIC)
    };
    let streamer = Streamer::new(
        config,
        jobs.spawner(),
        Arc::new(RealBackend::new()),
        stream_tables(),
    )
    .expect("a streamer");
    let mut drive = Drive::new(streamer, 11, (0, 1));
    let spec = WorldSpec::small();
    let mut desc = spec.desc(GRID);
    desc.cache_salt = salt;
    drive.add(GRID, spec, desc);
    for i in 0..420 {
        let s = f64::from(i) / 420.0;
        let height = 1200.0 * (1.0 - s) + 40.0 * s;
        drive.camera(
            spec.above(-400.0 + 500.0 * s, 150.0, height),
            DVec3::new(0.6, 0.2, -1.0),
            DVec3::new(70.0, 0.0, -160.0),
        );
        drive.step();
    }
    let stats = *drive.streamer.stats();
    let snapshot = Arc::clone(&drive.grids[0].snapshot);
    let log = drive.finish().log;
    // The pumps hold the store until the job system is gone.
    jobs.shutdown();
    Run {
        log,
        stats,
        snapshot,
    }
}

/// Every chunk the run inserted.
fn inserted(log: &[Op]) -> BTreeSet<LodKey> {
    let mut keys = BTreeSet::new();
    for op in log {
        match op {
            Op::Insert(key, _) => {
                keys.insert(key.lod);
            }
            Op::Group { inserts, .. } => keys.extend(inserts.iter().map(|(k, _)| k.lod)),
            _ => {}
        }
    }
    keys
}

fn hit_share(stats: &StreamStats) -> f64 {
    let lookups = stats.disk_hits + stats.disk_misses;
    if lookups == 0 {
        0.0
    } else {
        stats.disk_hits as f64 / lookups as f64
    }
}

#[test]
fn a_second_run_is_served_from_the_disk_with_the_same_commands() {
    let dir = TempDir::new("second");
    let cold = run(dir.path(), Some(99));
    let warm = run(dir.path(), Some(99));
    println!(
        "disk cache: cold run {} hits / {} misses, warm run {} hits / {} misses ({:.1} % hits \
         among level >= 3 lookups), {} sink commands each",
        cold.stats.disk_hits,
        cold.stats.disk_misses,
        warm.stats.disk_hits,
        warm.stats.disk_misses,
        100.0 * hit_share(&warm.stats),
        cold.log.len()
    );
    // The directory was empty: a hit of the cold run can only be a chunk the run built twice
    // and found under its own record the second time.
    assert!(
        cold.stats.disk_hits * 20 <= cold.stats.disk_misses,
        "{} hits",
        cold.stats.disk_hits
    );
    assert!(cold.stats.disk_misses > 20, "{}", cold.stats.disk_misses);
    assert!(
        hit_share(&warm.stats) >= 0.9,
        "{:.3}",
        hit_share(&warm.stats)
    );
    assert_eq!(warm.stats.disk_corrupt, 0);
    assert_eq!(
        cold.log, warm.log,
        "a disk hit gives the outcome of a fresh build"
    );
}

#[test]
fn records_sit_under_the_contract_key_and_only_for_levels_from_three() {
    let dir = TempDir::new("layout");
    let done = run(dir.path(), Some(99));
    let store = PackStore::open_read_only(dir.path()).expect("the cache directory");
    let keys = inserted(&done.log);
    let (mut coarse, mut coarse_found, mut fine) = (0, 0, 0);
    for &key in &keys {
        let record = store
            .get(&contract_key(&done.snapshot, 99, key))
            .expect("a readable store");
        if key.level >= 3 {
            coarse += 1;
            coarse_found += usize::from(record.is_some());
        } else {
            fine += 1;
            assert!(record.is_none(), "{key:?} below level 3 was written");
        }
        // The same chunk under another salt is never there.
        assert!(
            store
                .get(&contract_key(&done.snapshot, 98, key))
                .expect("a readable store")
                .is_none()
        );
    }
    println!(
        "disk layout: {coarse_found} of {coarse} inserted chunks of levels >= 3 found under \
         the contract key, none of {fine} finer ones; {} records in the store",
        store.usage().records
    );
    assert!(coarse > 20 && fine > 20, "{coarse} coarse, {fine} fine");
    assert_eq!(
        coarse_found, coarse,
        "every inserted coarse mesh was written"
    );
}

#[test]
fn grids_without_a_salt_never_touch_the_disk() {
    let dir = TempDir::new("saltless");
    let done = run(dir.path(), None);
    assert_eq!(done.stats.disk_hits + done.stats.disk_misses, 0);
    let store = PackStore::open_read_only(dir.path()).expect("the cache directory");
    println!(
        "salt-less grid: {} inserts, {} records",
        inserted(&done.log).len(),
        store.usage().records
    );
    assert_eq!(store.usage().records, 0);
}

#[test]
fn corrupt_values_and_foreign_keys_are_misses() {
    let dir = TempDir::new("corrupt");
    let clean = run(dir.path(), Some(99));
    let coarse: Vec<LodKey> = inserted(&clean.log)
        .into_iter()
        .filter(|key| key.level >= 3)
        .collect();
    {
        let store = PackStore::open(
            dir.path(),
            PackConfig {
                budget_bytes: 64 << 20,
                pack_bytes: 1 << 20,
                refresh_age: 4,
            },
        )
        .expect("the writer lock is free");
        for &key in &coarse {
            let record = contract_key(&clean.snapshot, 99, key);
            let mut value = store
                .get(&record)
                .expect("readable")
                .expect("written by the first run");
            // A byte of the mesh codec: the pack record stays intact, the value does not.
            value[10] ^= 0x5a;
            store.put(&record, &value).expect("written");
        }
    }
    let damaged = run(dir.path(), Some(99));
    let again = run(dir.path(), Some(99));
    println!(
        "corrupt records: {} of {} coarse inserts damaged; next run {} corrupt, {} hits, {} \
         misses; the run after {} hits / {} misses",
        coarse.len(),
        coarse.len(),
        damaged.stats.disk_corrupt,
        damaged.stats.disk_hits,
        damaged.stats.disk_misses,
        again.stats.disk_hits,
        again.stats.disk_misses
    );
    assert!(damaged.stats.disk_corrupt >= coarse.len() as u64 / 2);
    assert_eq!(damaged.log, clean.log, "corrupt records are rebuilt");
    assert_eq!(
        again.stats.disk_corrupt, 0,
        "the fresh builds replaced them"
    );
    assert!(
        hit_share(&again.stats) >= 0.9,
        "{:.3}",
        hit_share(&again.stats)
    );

    // A valid record under a key that differs in one byte is never read. The test holds the
    // writer lock of the directory, so the run opens it read-only and cannot hit records of
    // its own.
    let foreign = TempDir::new("foreign");
    let source = PackStore::open_read_only(dir.path()).expect("the cache directory");
    let store = PackStore::open(
        foreign.path(),
        PackConfig {
            budget_bytes: 64 << 20,
            pack_bytes: 1 << 20,
            refresh_age: 4,
        },
    )
    .expect("a fresh store");
    for (i, &key) in coarse.iter().enumerate() {
        let record = contract_key(&clean.snapshot, 99, key);
        let value = source
            .get(&record)
            .expect("readable")
            .expect("rewritten by the damaged run");
        let mut other = record.clone();
        // Salt, the zero bytes after the level, content hash, versions and stamp in turn. (A
        // changed level or position byte names another chunk of the run, whose key differs
        // from this one in exactly that byte: the store rightly serves the record there. The
        // unit test of the key covers all 64 bytes.)
        let byte = [8, 17, 18, 19, 32, 40, 44, 48, 52, 56][i % 10];
        other[byte] ^= 1;
        store.put(&other, &value).expect("written");
    }
    let unrelated = run(foreign.path(), Some(99));
    let records = store.usage().records;
    drop(store);
    println!(
        "foreign keys: {} records under one-byte-different keys; the read-only run: {} hits, {} \
         misses",
        records, unrelated.stats.disk_hits, unrelated.stats.disk_misses
    );
    assert!(unrelated.stats.disk_misses > 20);
    assert_eq!(unrelated.stats.disk_hits, 0);
    assert_eq!(records, coarse.len() as u64, "the run wrote nothing");
    assert_eq!(unrelated.log, clean.log);
}
