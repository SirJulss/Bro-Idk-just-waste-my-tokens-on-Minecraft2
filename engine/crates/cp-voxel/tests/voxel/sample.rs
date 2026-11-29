//! Padded samples into reused buffers and the family sample (STREAMING.md §3.2, §5.2):
//! exactly the cells and authored masks of `try_sample_padded`, overrides included.

// The benchmark reports its numbers on stdout.
#![allow(clippy::print_stdout)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::{
    BaseSource, Cancelled, CellEdit, FAMILY_REGION_SIZE, FAMILY_REGION_VOLUME, FamilyScratch,
    GeneratorIdentity, NodeClass, PADDED_VOLUME, PaddedChunk, SampleCancelled, VoxelSnapshot,
    VoxelWorld, WorldConfig, family_cells, padded_cells, padded_index, region_volume,
};
use parking_lot::Mutex;

use crate::common::{AIR, HillsBase, LEAVES, LOG, PLANK, STONE, WATER, range_i32, rng, tables};

/// Wraps a base and records the level and region of every fill.
struct RecordingBase<B> {
    inner: B,
    fills: Mutex<Vec<(u8, IAabb)>>,
}

impl<B: BaseSource> BaseSource for RecordingBase<B> {
    fn identity(&self) -> &GeneratorIdentity {
        self.inner.identity()
    }

    fn fill(
        &self,
        level: u8,
        region: IAabb,
        out: &mut [BlockStateId],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), Cancelled> {
        self.fills.lock().push((level, region));
        self.inner.fill(level, region, out, cancel)
    }

    fn classify(&self, key: LodKey) -> NodeClass {
        self.inner.classify(key)
    }

    fn subtree_empty(&self, key: LodKey) -> bool {
        self.inner.subtree_empty(key)
    }
}

fn never() -> bool {
    false
}

/// The hills with edits that leave override layers and edited halos on levels 0 to 5: single
/// cells on chunk borders, and boxes that change coarse cells on the borders of coarse chunks.
fn edited_world() -> (VoxelWorld, Arc<RecordingBase<HillsBase>>) {
    let base = Arc::new(RecordingBase {
        inner: HillsBase::new(),
        fills: Mutex::new(Vec::new()),
    });
    let config = WorldConfig {
        top_level: 6,
        ..WorldConfig::default()
    };
    let mut world = VoxelWorld::new(base.clone(), tables(), config);
    let mut rng = rng(31);
    let mut edits = Vec::new();
    let states = [AIR, STONE, PLANK, LOG, LEAVES, WATER];
    for _ in 0..2500 {
        let mut cell = IVec3::new(
            range_i32(&mut rng, -100, 100),
            range_i32(&mut rng, -40, 40),
            range_i32(&mut rng, -100, 100),
        );
        let axis = rng.range_u32(0, 3) as usize;
        cell[axis] = (cell[axis] >> 5) * 32 + if rng.range_u32(0, 2) == 0 { 0 } else { 31 };
        let state = states[rng.range_u32(0, states.len() as u32) as usize];
        edits.push(CellEdit { cell, state });
    }
    // Boxes across the borders of level 1 (64 m), 2 (128 m), 3 (256 m) and 4 (512 m) chunks.
    for (corner, size, state) in [
        (IVec3::new(-64 - 12, -20, -20), IVec3::new(24, 30, 40), AIR),
        (
            IVec3::new(128 - 10, 8, 64 - 10),
            IVec3::new(20, 30, 20),
            PLANK,
        ),
        (
            IVec3::new(-256 - 20, -8, 256 - 16),
            IVec3::new(40, 24, 32),
            STONE,
        ),
        (
            IVec3::new(512 - 24, -30, -512 - 24),
            IVec3::new(48, 40, 48),
            AIR,
        ),
        (IVec3::new(-30, 60, -30), IVec3::new(60, 12, 60), LEAVES),
    ] {
        for y in 0..size.y {
            for z in 0..size.z {
                for x in 0..size.x {
                    edits.push(CellEdit {
                        cell: corner + IVec3::new(x, y, z),
                        state,
                    });
                }
            }
        }
    }
    world.apply(&edits);
    (world, base)
}

/// What the overrides change in the padded chunk of `key`: (interior, face halo).
fn changed_by_overrides(
    snapshot: &VoxelSnapshot,
    key: LodKey,
    padded: &PaddedChunk,
) -> (bool, bool) {
    let mut base = vec![AIR; PADDED_VOLUME];
    snapshot
        .base()
        .fill(key.level, padded_cells(key), &mut base, &never)
        .expect("never cancelled");
    let (mut interior, mut halo) = (false, false);
    for y in -1..=32 {
        for z in -1..=32 {
            for x in -1..=32 {
                let outside = [x, y, z].iter().filter(|c| !(0..32).contains(*c)).count();
                let index = padded_index(x, y, z);
                if padded.cells()[index] != base[index] {
                    interior |= outside == 0;
                    halo |= outside == 1;
                }
            }
        }
    }
    (interior, halo)
}

/// Keys of levels `0..=max_level` with override layers, their face neighbours and random keys
/// around the edits, `count` of them.
fn sample_keys(snapshot: &VoxelSnapshot, max_level: u8, count: usize, seed: u64) -> Vec<LodKey> {
    let mut keys = BTreeSet::new();
    let mut rng = rng(seed);
    let layers: Vec<LodKey> = snapshot
        .overrides()
        .into_iter()
        .map(|(key, _)| key)
        .filter(|key| key.level <= max_level)
        .collect();
    // Edited chunks and their neighbours first, in a random order so every level shows up.
    let mut candidates = Vec::new();
    for &key in &layers {
        candidates.push(key);
        for face in Face::ALL {
            candidates.push(LodKey::new(key.level, key.pos + face.normal()));
        }
    }
    while keys.len() < count * 3 / 4 && !candidates.is_empty() {
        let index = rng.range_u32(0, candidates.len() as u32) as usize;
        keys.insert(candidates.swap_remove(index));
    }
    while keys.len() < count {
        let level = rng.range_u32(0, u32::from(max_level) + 1) as u8;
        let voxel = IVec3::new(
            range_i32(&mut rng, -700, 700),
            range_i32(&mut rng, -80, 100),
            range_i32(&mut rng, -700, 700),
        );
        keys.insert(LodKey::containing(level, voxel));
    }
    keys.into_iter().collect()
}

#[test]
fn sample_padded_with_equals_sample_padded() {
    let (world, _) = edited_world();
    let snapshot = world.snapshot();
    let keys = sample_keys(&snapshot, 4, 1000, 7);
    assert_eq!(keys.len(), 1000);
    let mut buffer = vec![BlockStateId(77); PADDED_VOLUME].into_boxed_slice();
    let address = buffer.as_ptr();
    let (mut own_layers, mut interiors, mut halos, mut coarse) = (0, 0, 0, 0);
    for &key in &keys {
        let expected = snapshot
            .try_sample_padded(key, &never)
            .expect("never cancelled");
        let padded = snapshot
            .try_sample_padded_with(key, &never, buffer)
            .expect("never cancelled");
        assert_eq!(padded, expected, "{key:?}");
        assert_eq!(padded.cells().as_ptr(), address, "the buffer is reused");
        own_layers += usize::from(snapshot.override_layer(key).is_some());
        let (interior, halo) = changed_by_overrides(&snapshot, key, &padded);
        interiors += usize::from(interior);
        halos += usize::from(halo);
        coarse += usize::from(key.level >= 2 && (interior || halo));
        buffer = padded.into_parts().1;
    }
    assert!(
        own_layers > 200 && interiors > 100 && halos > 100 && coarse > 20,
        "layers {own_layers}, edited interiors {interiors}, edited halos {halos}, \
         coarse {coarse}"
    );
}

#[test]
fn family_samples_equal_eight_padded_samples() {
    let (world, base) = edited_world();
    let snapshot = world.snapshot();
    let parents: Vec<LodKey> = {
        let mut parents = BTreeSet::new();
        for key in sample_keys(&snapshot, 4, 1200, 11) {
            parents.insert(key.parent().expect("below the maximum level"));
        }
        parents.into_iter().collect()
    };
    assert!(parents.len() >= 125, "{} families", parents.len());
    let mut scratch = FamilyScratch::new();
    let mut recycled: Option<BTreeSet<usize>> = None;
    let (mut children, mut interiors, mut halos) = (0, 0, 0);
    for &parent in &parents {
        base.fills.lock().clear();
        let family = snapshot
            .try_sample_padded_family(parent, &never, &mut scratch)
            .expect("never cancelled");
        assert_eq!(
            *base.fills.lock(),
            [(parent.level - 1, family_cells(parent))],
            "one fill of the family region"
        );
        let addresses: BTreeSet<usize> = family
            .iter()
            .map(|child| child.cells().as_ptr() as usize)
            .collect();
        if let Some(recycled) = &recycled {
            assert_eq!(&addresses, recycled, "the recycled buffers are reused");
        }
        for (child, key) in family.into_iter().zip(parent.children()) {
            assert_eq!(child.key(), key);
            let expected = snapshot
                .try_sample_padded(key, &never)
                .expect("never cancelled");
            assert_eq!(child, expected, "{key:?} of {parent:?}");
            let (interior, halo) = changed_by_overrides(&snapshot, key, &child);
            interiors += usize::from(interior);
            halos += usize::from(halo);
            children += 1;
            scratch.recycle(child);
        }
        recycled = Some(addresses);
    }
    assert!(
        children >= 1000 && interiors > 100 && halos > 100,
        "children {children}, edited interiors {interiors}, edited halos {halos}"
    );
    // More recycled buffers than a family needs are dropped.
    for _ in 0..3 {
        scratch.recycle(snapshot.sample_padded(LodKey::lod0(IVec3::ZERO)));
    }
    assert!(
        format!("{scratch:?}").contains("spare_buffers: 8"),
        "{scratch:?}"
    );
}

#[test]
fn cancelled_samples_hand_the_buffers_back() {
    let world = VoxelWorld::new(Arc::new(HillsBase::new()), tables(), WorldConfig::default());
    let snapshot = world.snapshot();
    // A surface chunk: the hills poll the callback for every column there.
    let key = LodKey::lod0(IVec3::new(2, 0, -1));
    let buffer = vec![AIR; PADDED_VOLUME].into_boxed_slice();
    let address = buffer.as_ptr();
    let SampleCancelled { cells } = snapshot
        .try_sample_padded_with(key, &|| true, buffer)
        .expect_err("cancelled");
    assert_eq!((cells.as_ptr(), cells.len()), (address, PADDED_VOLUME));
    let cancelled = SampleCancelled { cells };
    assert_eq!(cancelled.to_string(), "base generation was cancelled");
    assert!(format!("{cancelled:?}").contains("39304"));
    let error: Box<dyn std::error::Error> = Box::new(SampleCancelled {
        cells: Box::new([]),
    });
    assert_eq!(error.to_string(), Cancelled.to_string());
    // The buffer that came back serves the next sample.
    let padded = snapshot
        .try_sample_padded_with(key, &never, cancelled.cells)
        .expect("never cancelled");
    assert_eq!(padded.cells().as_ptr(), address);
    assert_eq!(padded, snapshot.sample_padded(key));

    // A cancelled family keeps the scratch's spare buffers.
    let parent = LodKey::new(2, IVec3::new(-1, 0, 0));
    let mut scratch = FamilyScratch::new();
    let family = snapshot
        .try_sample_padded_family(parent, &never, &mut scratch)
        .expect("never cancelled");
    let addresses: BTreeSet<usize> = family
        .iter()
        .map(|child| child.cells().as_ptr() as usize)
        .collect();
    for child in family {
        scratch.recycle(child);
    }
    assert_eq!(
        snapshot
            .try_sample_padded_family(parent, &|| true, &mut scratch)
            .unwrap_err(),
        Cancelled
    );
    let family = snapshot
        .try_sample_padded_family(parent, &never, &mut scratch)
        .expect("never cancelled");
    let again: BTreeSet<usize> = family
        .iter()
        .map(|child| child.cells().as_ptr() as usize)
        .collect();
    assert_eq!(again, addresses);
    for (child, key) in family.iter().zip(parent.children()) {
        assert_eq!(*child, snapshot.sample_padded(key));
    }
}

#[test]
fn the_family_region_holds_the_children_padded_regions() {
    let parent = LodKey::new(3, IVec3::new(-1, 0, 2));
    let region = family_cells(parent);
    assert_eq!(
        region,
        IAabb::new(IVec3::new(-65, -1, 127), IVec3::new(1, 65, 193))
    );
    assert_eq!(FAMILY_REGION_SIZE, 66);
    assert_eq!(FAMILY_REGION_VOLUME, 287_496);
    assert_eq!(region_volume(region), FAMILY_REGION_VOLUME);
    for (octant, child) in parent.children().into_iter().enumerate() {
        let padded = padded_cells(child);
        assert_eq!(padded.min - region.min, LodKey::octant_offset(octant) * 32);
        assert_eq!(padded.intersection(&region), Some(padded));
    }
}

#[test]
#[should_panic(expected = "exactly 34^3 cells")]
fn a_short_buffer_is_rejected() {
    let world = VoxelWorld::new(Arc::new(HillsBase::new()), tables(), WorldConfig::default());
    let short = vec![AIR; PADDED_VOLUME - 1].into_boxed_slice();
    let _ = world
        .snapshot()
        .try_sample_padded_with(LodKey::lod0(IVec3::ZERO), &never, short);
}

#[test]
#[should_panic(expected = "level-0 chunk has no children")]
fn a_level_zero_family_is_rejected() {
    let world = VoxelWorld::new(Arc::new(HillsBase::new()), tables(), WorldConfig::default());
    let _ = world.snapshot().try_sample_padded_family(
        LodKey::lod0(IVec3::ZERO),
        &never,
        &mut FamilyScratch::new(),
    );
}

fn mean_us(samples: &[Duration]) -> f64 {
    samples.iter().sum::<Duration>().as_secs_f64() * 1e6 / samples.len() as f64
}

/// The family sample against eight padded samples, and the reused buffer against a new one.
/// The test hills cost about 0.7 ns per cell and almost nothing per column, so this measures
/// the fixed costs of the family path (its fill touches 287,496 cells against 314,432 for
/// eight padded fills); a generator whose columns dominate gains up to the column ratio
/// 4,624 / 10,368 (STREAMING.md §5.2).
/// Run in release: `cargo test -p cp-voxel --release --test voxel -- --ignored --nocapture
/// bench_family`. Timings taken while other builds run on the machine are not reliable.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
fn bench_family_sample() {
    let world = VoxelWorld::new(Arc::new(HillsBase::new()), tables(), WorldConfig::default());
    let snapshot = world.snapshot();
    let mut scratch = FamilyScratch::new();
    let mut buffer = vec![AIR; PADDED_VOLUME].into_boxed_slice();
    let mut region = vec![AIR; FAMILY_REGION_VOLUME];
    for level in [1_u8, 3] {
        let (mut family, mut eight_new, mut eight_reused) = (Vec::new(), Vec::new(), Vec::new());
        let mut fill_only = Vec::new();
        for i in 0..100 {
            // Surface families; every one new, as the padded path always fills.
            let parent = LodKey::new(level, IVec3::new(i % 10 - 5, 0, i / 10 - 5));
            let start = Instant::now();
            snapshot
                .base()
                .fill(level - 1, family_cells(parent), &mut region, &never)
                .expect("never cancelled");
            fill_only.push(start.elapsed());
            let start = Instant::now();
            let children = snapshot
                .try_sample_padded_family(parent, &never, &mut scratch)
                .expect("never cancelled");
            family.push(start.elapsed());
            for child in children {
                scratch.recycle(child);
            }
            let start = Instant::now();
            for child in parent.children() {
                std::hint::black_box(snapshot.sample_padded(child));
            }
            eight_new.push(start.elapsed());
            let start = Instant::now();
            for child in parent.children() {
                let padded = snapshot
                    .try_sample_padded_with(child, &never, buffer)
                    .expect("never cancelled");
                buffer = std::hint::black_box(padded).into_parts().1;
            }
            eight_reused.push(start.elapsed());
        }
        println!(
            "family sample hills, children of level {}: family {:.1} us (its 66^3 fill alone \
             {:.1} us), 8 x sample_padded {:.1} us, 8 x sample_padded_with {:.1} us \
             (means of 100)",
            level - 1,
            mean_us(&family),
            mean_us(&fill_only),
            mean_us(&eight_new),
            mean_us(&eight_reused)
        );
    }
    // A constant base: the cost of the path itself, new buffer against reused buffer.
    let constant = VoxelWorld::new(
        Arc::new(crate::common::FnBase::new("test:constant", |_, _| STONE)),
        tables(),
        WorldConfig::default(),
    );
    let snapshot = constant.snapshot();
    let (mut new, mut reused) = (Vec::new(), Vec::new());
    for i in 0..1000 {
        let key = LodKey::lod0(IVec3::new(i, 0, 0));
        let start = Instant::now();
        std::hint::black_box(snapshot.sample_padded(key));
        new.push(start.elapsed());
        let start = Instant::now();
        let padded = snapshot
            .try_sample_padded_with(key, &never, buffer)
            .expect("never cancelled");
        buffer = std::hint::black_box(padded).into_parts().1;
        reused.push(start.elapsed());
    }
    println!(
        "padded sample of a constant base: new buffer {:.1} us, reused buffer {:.1} us \
         (means of 1000)",
        mean_us(&new),
        mean_us(&reused)
    );
}
