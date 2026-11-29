//! The planning API of streaming (STREAMING.md §3.2): declared shapes, `edited_within`,
//! `quick_class`, `quick_subtree_empty` and `WorldConfig::for_root_level`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cp_core::block::BlockFlags;
use cp_core::coords::{CHUNK_VOLUME, LodKey};
use cp_core::hash::{Rng, hash_ivec3};
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::{
    BaseSource, Cancelled, CellEdit, GeneratorIdentity, NodeClass, SourceShape, VoxelWorld,
    WorldConfig, chunk_cells,
};

use crate::common::{
    AIR, FnBase, GLASS, PLANK, STONE, WATER, fill_with, identity, range_i32, rng, tables,
};

/// A base with a known core and hull: stone where a cell centre lies strictly inside the core,
/// air where it lies outside the closed hull, and a hashed mix of air, stone, water and glass
/// in between, centres on the boxes' faces included. It declares exactly these boxes, so
/// every claim of the shape is tested against cells that break it if it is wrong.
struct ShellSource {
    identity: GeneratorIdentity,
    shape: SourceShape,
}

impl ShellSource {
    fn new(shape: SourceShape) -> Self {
        Self {
            identity: identity("test:shell"),
            shape,
        }
    }

    fn cell(&self, level: u8, cell: IVec3) -> BlockStateId {
        // Doubled centres are integers on every level.
        let centre = |axis: usize| (2 * i64::from(cell[axis]) + 1) << level;
        let inside = |b: IAabb, strict: bool| {
            (0..3).all(|a| {
                let (low, high, c) = (2 * i64::from(b.min[a]), 2 * i64::from(b.max[a]), centre(a));
                if strict {
                    low < c && c < high
                } else {
                    low <= c && c <= high
                }
            })
        };
        if inside(self.shape.core, true) {
            STONE
        } else if self.shape.hull.is_empty() || !inside(self.shape.hull, false) {
            AIR
        } else {
            match hash_ivec3(0x5EED + u64::from(level), cell) % 4 {
                0 => AIR,
                1 => STONE,
                2 => WATER,
                _ => GLASS,
            }
        }
    }

    fn cells(&self, key: LodKey) -> Vec<BlockStateId> {
        let mut cells = vec![AIR; CHUNK_VOLUME];
        self.fill(key.level, chunk_cells(key), &mut cells, &|| false)
            .expect("never cancelled");
        cells
    }
}

impl BaseSource for ShellSource {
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
        fill_with(level, region, out, cancel, |level, cell| {
            self.cell(level, cell)
        })
    }

    /// Exact, from the cells.
    fn classify(&self, key: LodKey) -> NodeClass {
        exact_class(&self.cells(key))
    }

    /// Conservative: the voxel box misses the hull grown by one voxel.
    fn subtree_empty(&self, key: LodKey) -> bool {
        !key.aabb_voxels().intersects(&self.shape.hull.expand(1))
    }

    fn shape(&self) -> Option<SourceShape> {
        Some(self.shape)
    }
}

fn exact_class(cells: &[BlockStateId]) -> NodeClass {
    let flags = tables().flags;
    if cells.iter().all(|state| state.is_air()) {
        NodeClass::Empty
    } else if cells
        .iter()
        .all(|state| flags[state.index()].contains(BlockFlags::OPAQUE))
    {
        NodeClass::Opaque
    } else {
        NodeClass::Mixed
    }
}

/// Faces on cell centres of many levels: a face at `odd · 2^(L−1)` meets the centres of
/// level `L` (−1023: 1, −514: 2, −2044: 3, 1544: 4, 912: 5, 1800: 4, −2560: 10, −1280: 9,
/// −3072: 11, 2049: 1, 1350: 2, 2304: 9), all axes different.
fn faceted_shape() -> SourceShape {
    SourceShape {
        core: IAabb::new(IVec3::new(-1023, -514, -2044), IVec3::new(1544, 912, 1800)),
        hull: IAabb::new(
            IVec3::new(-2560, -1280, -3072),
            IVec3::new(2049, 1350, 2304),
        ),
    }
}

/// The class of the definition along each axis, with the 32 centres of the chunk as `f64`.
fn reference_class(shape: &SourceShape, key: LodKey) -> Option<NodeClass> {
    let size = f64::from(key.cell_size());
    let centres =
        |axis: usize| (0..32).map(move |i| (f64::from(key.pos[axis] * 32 + i) + 0.5) * size);
    let opaque = (0..3).all(|a| {
        centres(a).all(|c| f64::from(shape.core.min[a]) < c && c < f64::from(shape.core.max[a]))
    });
    let empty = shape.hull.is_empty()
        || (0..3).any(|a| {
            !centres(a)
                .any(|c| f64::from(shape.hull.min[a]) <= c && c <= f64::from(shape.hull.max[a]))
        });
    match (empty, opaque) {
        (true, false) => Some(NodeClass::Empty),
        (false, true) => Some(NodeClass::Opaque),
        _ => None,
    }
}

/// The voxel box of `key` misses the hull, computed in `i64` without `IAabb`.
fn reference_subtree_empty(shape: &SourceShape, key: LodKey) -> bool {
    let extent = 32_i64 << key.level;
    let hull = shape.hull;
    hull.is_empty()
        || (0..3).any(|a| {
            let low = i64::from(key.pos[a]) * extent;
            low + extent <= i64::from(hull.min[a]) || i64::from(hull.max[a]) <= low
        })
}

/// True when a cell centre of `key` lies on a face plane of the core or the hull.
fn centre_on_a_face(shape: &SourceShape, key: LodKey) -> bool {
    (0..3).any(|a| {
        let faces = [
            shape.core.min[a],
            shape.core.max[a],
            shape.hull.min[a],
            shape.hull.max[a],
        ];
        (0..32).any(|i| {
            let doubled = (2 * i64::from(key.pos[a] * 32 + i) + 1) << key.level;
            faces.iter().any(|&face| doubled == 2 * i64::from(face))
        })
    })
}

/// A random key of a level in `0..12`, near a face of the core or hull in nine cases out of
/// ten, anywhere in a large box otherwise.
fn random_key(rng: &mut Rng, shape: &SourceShape) -> LodKey {
    let level = rng.range_u32(0, 12) as u8;
    let extent = 32 << level;
    let mut point = IVec3::new(
        range_i32(rng, -5000, 5000),
        range_i32(rng, -5000, 5000),
        range_i32(rng, -5000, 5000),
    );
    if rng.range_u32(0, 10) != 0 {
        let boxed = if rng.range_u32(0, 2) == 0 {
            shape.core
        } else {
            shape.hull
        };
        let axis = rng.range_u32(0, 3) as usize;
        for a in 0..3 {
            point[a] = range_i32(rng, boxed.min[a] - extent, boxed.max[a] + extent);
        }
        let face = if rng.range_u32(0, 2) == 0 {
            boxed.min[axis]
        } else {
            boxed.max[axis]
        };
        point[axis] = face + range_i32(rng, -2 * extent, 2 * extent + 1);
    }
    LodKey::containing(level, point)
}

#[test]
fn shapes_never_contradict_fill_classify_or_subtree_empty() {
    let shape = faceted_shape();
    let source = ShellSource::new(shape);
    let flags = tables().flags;
    let world = VoxelWorld::new(
        Arc::new(ShellSource::new(shape)),
        tables(),
        WorldConfig::for_root_level(12),
    );
    let snapshot = world.snapshot();
    assert_eq!(snapshot.shape(), Some(shape));
    let mut rng = rng(3);
    // Classes claimed, empty subtrees, keys with a cell centre on a face of a box.
    let (mut empty, mut opaque, mut unknown) = (0, 0, 0);
    let (mut subtrees, mut on_faces) = (0, 0);
    for _ in 0..5000 {
        let key = random_key(&mut rng, &shape);
        on_faces += usize::from(centre_on_a_face(&shape, key));
        let class = shape.class_of(key);
        assert_eq!(class, reference_class(&shape, key), "{key:?}");
        let subtree_empty = shape.subtree_empty(key);
        assert_eq!(
            subtree_empty,
            reference_subtree_empty(&shape, key),
            "{key:?}"
        );
        // The snapshot of an unedited world answers with the shape.
        assert!(!snapshot.edited_within(key));
        assert_eq!(snapshot.quick_class(key), class, "{key:?}");
        assert_eq!(snapshot.quick_subtree_empty(key), subtree_empty, "{key:?}");

        let cells = source.cells(key);
        let all_air = cells.iter().all(|state| state.is_air());
        let all_opaque = cells
            .iter()
            .all(|state| flags[state.index()].contains(BlockFlags::OPAQUE));
        match class {
            Some(NodeClass::Empty) => {
                empty += 1;
                assert!(all_air, "{key:?} claimed empty");
                assert_ne!(source.classify(key), NodeClass::Opaque, "{key:?}");
            }
            Some(NodeClass::Opaque) => {
                opaque += 1;
                assert!(all_opaque, "{key:?} claimed opaque");
                assert_ne!(source.classify(key), NodeClass::Empty, "{key:?}");
                assert!(!source.subtree_empty(key), "{key:?}");
            }
            _ => unknown += 1,
        }
        if subtree_empty {
            subtrees += 1;
            assert_eq!(class, Some(NodeClass::Empty), "{key:?}");
            // Some descendant chunks, down to level 0, are air as well.
            for _ in 0..2 {
                let level = rng.range_u32(0, u32::from(key.level) + 1) as u8;
                let extent = key.aabb_voxels().size().x;
                let inside = key.origin_voxel()
                    + IVec3::new(
                        range_i32(&mut rng, 0, extent),
                        range_i32(&mut rng, 0, extent),
                        range_i32(&mut rng, 0, extent),
                    );
                let descendant = LodKey::containing(level, inside);
                assert!(key.contains(&descendant));
                assert!(
                    source.cells(descendant).iter().all(|state| state.is_air()),
                    "{descendant:?} below the empty subtree {key:?}"
                );
            }
        }
    }
    // The keys reach every answer and the faces of the boxes.
    assert!(
        empty > 300 && opaque > 200 && unknown > 500 && subtrees > 200 && on_faces > 40,
        "empty {empty}, opaque {opaque}, unknown {unknown}, subtrees {subtrees}, \
         on faces {on_faces}"
    );
}

/// The level-0 cells with an explicit override, tracked next to the world.
type Overrides = BTreeMap<[i32; 3], BlockStateId>;

fn apply(world: &mut VoxelWorld, overrides: &mut Overrides, edits: &[CellEdit]) {
    world.apply(edits);
    for edit in edits {
        if edit.state.is_unchanged() {
            overrides.remove(&edit.cell.to_array());
        } else {
            overrides.insert(edit.cell.to_array(), edit.state);
        }
    }
}

/// An explicit override lies inside the voxel box of `key`.
fn reference_edited(overrides: &Overrides, key: LodKey) -> bool {
    let aabb = key.aabb_voxels();
    overrides
        .keys()
        .any(|&cell| aabb.contains(IVec3::from_array(cell)))
}

#[test]
fn quick_class_is_unknown_wherever_an_override_lies_inside() {
    let top_level = 6;
    let shape = faceted_shape();
    let config = WorldConfig {
        top_level,
        ..WorldConfig::default()
    };
    let mut world = VoxelWorld::new(Arc::new(ShellSource::new(shape)), tables(), config);
    let mut overrides = Overrides::new();
    // A dug tunnel deep in the core, a platform far above the hull, cells in the shell, on
    // chunk borders and at negative coordinates.
    let mut edits = Vec::new();
    for x in -40..40 {
        edits.push(CellEdit {
            cell: IVec3::new(x, -3, 7),
            state: AIR,
        });
    }
    for x in 0..5 {
        for z in 0..5 {
            edits.push(CellEdit {
                cell: IVec3::new(300 + x, 4000, -700 + z),
                state: PLANK,
            });
        }
    }
    let mut rng = rng(17);
    for _ in 0..200 {
        let face = rng.range_u32(0, 3) as usize;
        let mut cell = IVec3::new(
            range_i32(&mut rng, -2600, 2100),
            range_i32(&mut rng, -1300, 1400),
            range_i32(&mut rng, -3100, 2400),
        );
        cell[face] = (cell[face] >> 5) * 32 + if rng.range_u32(0, 2) == 0 { 0 } else { 31 };
        let state = [AIR, STONE, PLANK, WATER][rng.range_u32(0, 4) as usize];
        edits.push(CellEdit { cell, state });
    }
    apply(&mut world, &mut overrides, &edits);
    let snapshot = world.snapshot();

    // Every key with an override layer inside, on every level up to the top level and above.
    let layers = snapshot.overrides();
    assert!(layers.len() > 200, "{} layers", layers.len());
    let mut checked = 0;
    for (layer, _) in &layers {
        for level in layer.level..=top_level + 3 {
            let key = layer.ancestor_at(level).expect("a valid level");
            assert!(snapshot.edited_within(key), "{key:?} holds {layer:?}");
            assert_eq!(snapshot.quick_class(key), None, "{key:?} holds {layer:?}");
            assert!(
                !snapshot.quick_subtree_empty(key),
                "{key:?} holds {layer:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 1000, "{checked}");

    // Around the edits, on every level: edited_within equals the brute force, and keys without
    // an edit inside answer with the shape.
    let mut keys: Vec<LodKey> = Vec::new();
    for &cell in overrides.keys().step_by(7) {
        for level in 0..=top_level + 3 {
            let centre = LodKey::containing(level, IVec3::from_array(cell));
            for (dx, dy, dz) in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, 0, -1)] {
                keys.push(LodKey::new(level, centre.pos + IVec3::new(dx, dy, dz)));
            }
        }
    }
    keys.sort_unstable();
    keys.dedup();
    let (mut edited, mut clean, mut claimed) = (0, 0, 0);
    for &key in &keys {
        let expected = reference_edited(&overrides, key);
        assert_eq!(snapshot.edited_within(key), expected, "{key:?}");
        if expected {
            edited += 1;
            assert_eq!(snapshot.quick_class(key), None, "{key:?}");
            assert!(!snapshot.quick_subtree_empty(key), "{key:?}");
        } else {
            clean += 1;
            assert_eq!(snapshot.quick_class(key), shape.class_of(key), "{key:?}");
            assert_eq!(
                snapshot.quick_subtree_empty(key),
                shape.subtree_empty(key),
                "{key:?}"
            );
            claimed += usize::from(shape.class_of(key).is_some());
        }
    }
    assert!(
        edited > 200 && clean > 200 && claimed > 50,
        "edited {edited}, clean {clean}, claimed {claimed}"
    );

    // The platform in the sky: its own chunk is unknown now, the air next to it still empty.
    let platform = LodKey::containing(0, IVec3::new(300, 4000, -700));
    assert_eq!(snapshot.quick_class(platform), None);
    let beside = LodKey::new(0, platform.pos + IVec3::new(0, 1, 0));
    assert_eq!(snapshot.quick_class(beside), Some(NodeClass::Empty));
    assert!(snapshot.quick_subtree_empty(beside));
    assert!(!snapshot.quick_subtree_empty(platform.ancestor_at(4).expect("valid")));

    // Reverting every edit gives the shape's answers back.
    let reverts: Vec<CellEdit> = overrides
        .keys()
        .map(|&cell| CellEdit {
            cell: IVec3::from_array(cell),
            state: BlockStateId::UNCHANGED,
        })
        .collect();
    apply(&mut world, &mut overrides, &reverts);
    assert!(overrides.is_empty());
    let reverted = world.snapshot();
    assert!(reverted.overrides().is_empty());
    for &key in &keys {
        assert!(!reverted.edited_within(key), "{key:?}");
        assert_eq!(reverted.quick_class(key), shape.class_of(key), "{key:?}");
    }
    // The old snapshot keeps its answers.
    assert_eq!(snapshot.quick_class(platform), None);
}

#[test]
fn sources_without_a_shape_and_all_air_shapes() {
    // No declared shape: nothing is claimed, but edits are still seen.
    let mut world = VoxelWorld::new(
        Arc::new(FnBase::new("test:stone", |_, _| STONE)),
        tables(),
        WorldConfig::for_root_level(4),
    );
    world.apply(&[CellEdit {
        cell: IVec3::new(5, 5, 5),
        state: AIR,
    }]);
    let snapshot = world.snapshot();
    assert_eq!(snapshot.shape(), None);
    let edited = LodKey::lod0(IVec3::ZERO);
    let other = LodKey::lod0(IVec3::new(4, 0, 0));
    for key in [edited, other, LodKey::new(7, IVec3::ZERO)] {
        assert_eq!(snapshot.quick_class(key), None, "{key:?}");
        assert!(!snapshot.quick_subtree_empty(key), "{key:?}");
    }
    assert!(snapshot.edited_within(edited) && !snapshot.edited_within(other));
    // Above the top level (4) the level-4 layers answer.
    assert!(snapshot.edited_within(LodKey::new(7, IVec3::ZERO)));
    assert!(!snapshot.edited_within(LodKey::new(7, IVec3::new(0, -1, 0))));

    // An all-air shape claims every chunk empty, except where a block was placed.
    struct Sky(GeneratorIdentity);
    impl BaseSource for Sky {
        fn identity(&self) -> &GeneratorIdentity {
            &self.0
        }
        fn fill(
            &self,
            level: u8,
            region: IAabb,
            out: &mut [BlockStateId],
            cancel: &dyn Fn() -> bool,
        ) -> Result<(), Cancelled> {
            fill_with(level, region, out, cancel, |_, _| AIR)
        }
        fn classify(&self, _key: LodKey) -> NodeClass {
            NodeClass::Empty
        }
        fn subtree_empty(&self, _key: LodKey) -> bool {
            true
        }
        fn shape(&self) -> Option<SourceShape> {
            Some(SourceShape::ALL_AIR)
        }
    }
    let mut world = VoxelWorld::new(
        Arc::new(Sky(identity("test:sky"))),
        tables(),
        WorldConfig::for_root_level(10),
    );
    let block = IVec3::new(-100, 2000, 64);
    world.apply(&[CellEdit {
        cell: block,
        state: PLANK,
    }]);
    let snapshot = world.snapshot();
    let mut rng = rng(5);
    for _ in 0..500 {
        let level = rng.range_u32(0, 13) as u8;
        let key = LodKey::containing(
            level,
            IVec3::new(
                range_i32(&mut rng, -9000, 9000),
                range_i32(&mut rng, -9000, 9000),
                range_i32(&mut rng, -9000, 9000),
            ),
        );
        let holds_block = key.aabb_voxels().contains(block);
        assert_eq!(snapshot.edited_within(key), holds_block, "{key:?}");
        let expected = (!holds_block).then_some(NodeClass::Empty);
        assert_eq!(snapshot.quick_class(key), expected, "{key:?}");
        assert_eq!(snapshot.quick_subtree_empty(key), !holds_block, "{key:?}");
    }
    for level in 0..=12 {
        let key = LodKey::containing(level, block);
        assert_eq!(snapshot.quick_class(key), None, "{key:?}");
        assert!(!snapshot.quick_subtree_empty(key), "{key:?}");
    }
}

#[test]
fn world_config_for_a_root_level() {
    const HEIMAT: WorldConfig = WorldConfig::for_root_level(10);
    assert_eq!(
        HEIMAT,
        WorldConfig {
            top_level: 10,
            cache_bytes: 128 << 20
        }
    );
    assert_eq!(WorldConfig::for_root_level(0).top_level, 0);
    assert_eq!(WorldConfig::for_root_level(20).top_level, 20);
    assert_eq!(
        WorldConfig::default().cache_bytes,
        HEIMAT.cache_bytes,
        "same cache as the plane worlds"
    );
    let world = VoxelWorld::new(
        Arc::new(ShellSource::new(faceted_shape())),
        tables(),
        HEIMAT,
    );
    assert_eq!(world.edits().top_level(), 10);
    assert_eq!(world.cache_usage().budget, 128 << 20);
}

#[test]
#[should_panic(expected = "root level above MAX_LOD_LEVEL")]
fn world_config_rejects_levels_above_the_maximum() {
    let _ = WorldConfig::for_root_level(21);
}

/// Frame-thread cost of the planning queries: `quick_class` and `quick_subtree_empty` of
/// 6,000 keys of levels 0 to 10 (a selection walk's budget of visits, STREAMING.md §2.3) on a
/// snapshot of a world with root level 10 and 300 scattered edits.
/// `cargo test -p cp-voxel --release --test voxel -- --ignored --nocapture bench_quick`.
/// Timings taken while other builds run on the machine are not reliable.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
#[allow(clippy::print_stdout)]
fn bench_quick_class() {
    let shape = faceted_shape();
    let mut world = VoxelWorld::new(
        Arc::new(ShellSource::new(shape)),
        tables(),
        WorldConfig::for_root_level(10),
    );
    let mut rng = rng(23);
    let edits: Vec<CellEdit> = (0..300)
        .map(|_| CellEdit {
            cell: IVec3::new(
                range_i32(&mut rng, -2500, 2000),
                range_i32(&mut rng, -1200, 1300),
                range_i32(&mut rng, -3000, 2300),
            ),
            state: PLANK,
        })
        .collect();
    world.apply(&edits);
    let snapshot = world.snapshot();
    let layers = snapshot.overrides().len();
    let mut keys = Vec::new();
    while keys.len() < 6000 {
        let key = random_key(&mut rng, &shape);
        if key.level <= 10 {
            keys.push(key);
        }
    }
    let mut samples: Vec<Duration> = Vec::new();
    let mut answered = 0_usize;
    for _ in 0..200 {
        let start = Instant::now();
        for &key in &keys {
            answered += usize::from(snapshot.quick_class(key).is_some());
            answered += usize::from(snapshot.quick_subtree_empty(key));
        }
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    let us = |duration: Duration| duration.as_secs_f64() * 1e6;
    let mean = samples.iter().sum::<Duration>() / samples.len() as u32;
    println!(
        "quick_class + quick_subtree_empty of 6000 keys ({layers} override layers): mean {:.1} us, \
         p50 {:.1} us, p99 {:.1} us, max {:.1} us per walk ({:.1} ns per key); {} answers",
        us(mean),
        us(samples[samples.len() / 2]),
        us(samples[samples.len() * 99 / 100]),
        us(samples[samples.len() - 1]),
        us(mean) * 1000.0 / 6000.0,
        std::hint::black_box(answered) / samples.len()
    );
}
