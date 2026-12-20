//! Edits (STREAMING.md §7.8, I11): all displayed chunks a receipt made dirty change in one
//! `apply_group` call, at most 2 frames after the receipt; building into air inserts chunks in
//! the group; continuous digging applies groups in order.

// The tests print what they measure (as the other crates' measurement tests do).
#![allow(clippy::print_stdout)]

use std::collections::BTreeSet;

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_stream::{FadeCmd, StreamMode};
use cp_voxel::{CellEdit, EditReceipt};

use crate::mock::{GRID, Harness, Op, STONE, Setup, WorldSpec};

/// A box of edits `[min, min + size)`.
fn edits(min: IVec3, size: IVec3, state: BlockStateId) -> Vec<CellEdit> {
    let mut out = Vec::new();
    for y in 0..size.y {
        for z in 0..size.z {
            for x in 0..size.x {
                out.push(CellEdit {
                    cell: min + IVec3::new(x, y, z),
                    state,
                });
            }
        }
    }
    out
}

/// The keys a sink operation touches.
fn touched(op: &Op) -> Vec<ChunkKey> {
    match op {
        Op::Insert(key, _) | Op::SetDisplay(key, _) => vec![*key],
        Op::Replace(key) | Op::Remove(key) => vec![*key],
        Op::Group {
            inserts,
            replaces,
            removes,
            displays,
        } => inserts
            .iter()
            .map(|(k, _)| *k)
            .chain(replaces.iter().copied())
            .chain(removes.iter().copied())
            .chain(displays.iter().map(|(k, _)| *k))
            .collect(),
        Op::Flush(_) => Vec::new(),
    }
}

/// The dirty keys of `receipt` that the sink shows (held, not hidden) now.
fn shown_dirty(h: &Harness, receipt: &EditReceipt) -> BTreeSet<LodKey> {
    let held = h.held(GRID);
    receipt
        .dirty
        .iter()
        .copied()
        .filter(|key| {
            held.get(key)
                .is_some_and(|item| item.display.fade != FadeCmd::Hidden)
        })
        .collect()
}

fn settled_near(spec: &WorldSpec, group_delay: u32) -> Harness {
    let mut h = Harness::new(
        crate::mock::test_config(StreamMode::Settle),
        &[(GRID, *spec)],
        Setup::default(),
    );
    crate::mock::lock(&h.ctl).group_delay = group_delay;
    h.camera(
        spec.above(100.0, 50.0, 3.0),
        DVec3::new(1.0, 0.0, -0.6),
        DVec3::ZERO,
    );
    h.settle(3000);
    h.streamer.set_mode(StreamMode::Realtime);
    h
}

#[test]
fn edit_groups_arrive_in_one_apply_group() {
    let spec = WorldSpec::small();
    for delay in [0, 1] {
        let mut h = settled_near(&spec, delay);
        // A 3 × 3 × 3 dig at a corner of four level-0 chunks, just below the surface.
        let top = spec.centre.z + spec.half - 1;
        let corner = IVec3::new(128, 64, top - 2);
        let receipt = h.edit(
            GRID,
            &edits(
                corner - IVec3::new(1, 1, 0),
                IVec3::splat(3),
                BlockStateId::AIR,
            ),
        );
        let expected = shown_dirty(&h, &receipt);
        assert!(expected.len() >= 4, "{expected:?}");
        let start = h.sink.log.len();
        let first_frame = h.frame + 1;
        let mut applied_at = None;
        for _ in 0..4 {
            h.step();
            if applied_at.is_none()
                && h.sink.log[start..]
                    .iter()
                    .any(|op| matches!(op, Op::Group { .. }))
            {
                applied_at = Some(h.frame);
            }
        }
        let applied_at = applied_at.expect("the group was applied");
        let latency = applied_at - first_frame;
        assert!(
            latency <= 1 + u64::from(delay),
            "group latency {latency} frames"
        );
        let ops = &h.sink.log[start..];
        let groups: Vec<&Op> = ops
            .iter()
            .filter(|op| matches!(op, Op::Group { .. }))
            .collect();
        assert_eq!(groups.len(), 1, "one apply_group per receipt frame");
        let in_group: BTreeSet<LodKey> = touched(groups[0]).iter().map(|k| k.lod).collect();
        for key in &expected {
            assert!(in_group.contains(key), "{key:?} is not in the group");
        }
        // Nothing else changed the dirty chunks' meshes before the group.
        let group_index = ops
            .iter()
            .position(|o| matches!(o, Op::Group { .. }))
            .expect("the group");
        for op in &ops[..group_index] {
            if let Op::Replace(key) | Op::Remove(key) | Op::Insert(key, _) = op {
                assert!(
                    !expected.contains(&key.lod),
                    "{key:?} changed outside its group"
                );
            }
        }
        // The shown meshes carry the receipt's revision.
        let held = h.held(GRID);
        for key in &expected {
            if let Some(item) = held.get(key) {
                assert_eq!(item.mesh.rev, receipt.revision, "{key:?} shows an old mesh");
            }
        }
        println!(
            "group delay {delay}: {} shown dirty chunks applied {latency} frames after the receipt",
            expected.len()
        );
        assert!(h.streamer.stats().group_frames_max <= 2);
    }
}

#[test]
fn building_into_air_inserts_in_the_group() {
    let spec = WorldSpec::small();
    let mut h = settled_near(&spec, 0);
    // The void leaf of the cut 20 m above the ground near the eye, and a block of 2 × 2 × 2 of
    // its cells: it shows at the leaf's level (four solid children per parent cell).
    let target = spec.above(105.0, 52.0, 20.0);
    let leaf = h
        .streamer
        .cut(GRID)
        .into_iter()
        .find(|leaf| leaf.key.aabb_voxels().as_daabb().contains(target))
        .expect("a leaf contains the point");
    assert!(leaf.void, "{leaf:?} should be air");
    let cell = leaf.key.cell_size();
    let corner = (target.floor().as_ivec3() / cell) * cell;
    let receipt = h.edit(GRID, &edits(corner, IVec3::splat(2 * cell), STONE));
    assert!(
        receipt.dirty.contains(&leaf.key),
        "{:?} is not dirty",
        leaf.key
    );
    let start = h.sink.log.len();
    h.step();
    h.step();
    let inserts: usize = h.sink.log[start..]
        .iter()
        .map(|op| match op {
            Op::Group { inserts, .. } => inserts.len(),
            _ => 0,
        })
        .sum();
    println!("building into air: {inserts} chunks inserted by the group");
    assert!(
        inserts > 0,
        "the new blocks were not inserted by their group"
    );
    // The block is drawn by the formerly void leaf.
    assert!(
        h.held(GRID).contains_key(&leaf.key),
        "{:?} is not held",
        leaf.key
    );
}

/// A settled view and a dig of one level-1 cell in the boundary layer of an opaque level-1 leaf,
/// towards a coarser opaque leaf that is a walls-only chunk without a mesh.
struct BoundaryDig {
    h: Harness,
    leaf: LodKey,
    coarser: LodKey,
    cell: IVec3,
}

fn boundary_dig() -> BoundaryDig {
    let spec = WorldSpec::small();
    let mut h = settled_near(&spec, 0);
    crate::mock::lock(&h.ctl).delay = (6, 6);
    let eye = spec.above(100.0, 50.0, 3.0);
    // The cut leaf 50–115 m below the eye.
    let below = DVec3::new(eye.x, eye.y, f64::from(spec.centre.z + spec.half) - 83.0);
    let leaf = h
        .streamer
        .cut(GRID)
        .into_iter()
        .find(|leaf| leaf.key.aabb_voxels().as_daabb().contains(below))
        .expect("a leaf below the eye");
    assert_eq!(leaf.key.level, 1, "{leaf:?}");
    assert_eq!(leaf.class, Some(cp_voxel::NodeClass::Opaque), "{leaf:?}");
    // A face of the leaf beyond which a coarser opaque leaf lies.
    let cut = h.streamer.cut(GRID);
    let (face, coarser) = Face::ALL
        .iter()
        .find_map(|&face| {
            let beyond = LodKey::new(leaf.key.level, leaf.key.pos + face.normal());
            cut.iter()
                .find(|other| {
                    other.key.level > leaf.key.level
                        && other.key.contains(&beyond)
                        && other.class == Some(cp_voxel::NodeClass::Opaque)
                        && !other.held
                })
                .map(|other| (face, other.key))
        })
        .expect("a coarser opaque leaf next to the level-1 leaf");
    // One cell of level 1 (2 × 2 × 2 voxels) in the leaf's boundary layer of that face, away
    // from its edges.
    let b = leaf.key.aabb_voxels();
    let mut cell = (b.min + b.max) / 2 + IVec3::splat(4);
    cell[face.axis()] = if face.is_negative() {
        b.min[face.axis()]
    } else {
        b.max[face.axis()] - 2
    };
    let receipt = h.edit(GRID, &edits(cell, IVec3::splat(2), BlockStateId::AIR));
    assert!(
        receipt.class_changes.iter().any(|c| c.key == leaf.key),
        "the dig changes the leaf's class: {:?}",
        receipt.class_changes
    );
    assert!(
        !receipt.dirty.contains(&coarser),
        "the dig must not change the coarser neighbour {coarser:?}: {:?}",
        receipt.dirty
    );
    BoundaryDig {
        h,
        leaf: leaf.key,
        coarser,
        cell,
    }
}

#[test]
fn walls_only_neighbours_are_built_with_the_group() {
    // A dig in the boundary layer of an opaque level-1 leaf (inside the declared core, never
    // split) towards a coarser opaque leaf: the level-1 leaf no longer shows cubes on the whole
    // face they share, so the coarser neighbour must show its wall towards it in the flush that
    // shows the dig. (A dig in the middle of the leaf leaves its faces solid and turns no wall
    // on: the solid-face rule of `cp_stream::walls`.) The neighbour is a walls-only chunk
    // without a mesh (Lazy), and the dig of one level-1 cell does not change the coarser cells
    // of its halo, so it is not part of the receipt: built through the streaming queue (6
    // frames behind here), the group waited for it for 7 frames; built with the group, it is
    // applied when the group's own builds are.
    let BoundaryDig { mut h, coarser, .. } = boundary_dig();
    let start = h.sink.log.len();
    for _ in 0..10 {
        h.step();
    }
    let groups: Vec<&Op> = h.sink.log[start..]
        .iter()
        .filter(|op| matches!(op, Op::Group { .. }))
        .collect();
    assert_eq!(groups.len(), 1, "one group");
    let Op::Group { inserts, .. } = groups[0] else {
        unreachable!()
    };
    let walls: Vec<LodKey> = inserts
        .iter()
        .map(|(key, _)| key.lod)
        .filter(|key| *key == coarser)
        .collect();
    let stats = h.streamer.stats();
    println!(
        "dig in an opaque level-1 leaf towards {coarser:?}: the group inserted {} chunks, {} of \
         them the walls-only neighbour, {} frames after the receipt",
        inserts.len(),
        walls.len(),
        stats.group_frames_max
    );
    assert!(
        !walls.is_empty(),
        "no walls-only neighbour was inserted with the group"
    );
    assert!(
        stats.group_frames_max <= 1,
        "the group waited {} frames (I11: at most 2; its builds take 0)",
        stats.group_frames_max
    );
}

#[test]
fn a_group_takes_the_last_wall_of_a_neighbour_away_without_a_false_alarm() {
    // The dig is closed again: no wall of the coarser neighbour is needed any more, and the group
    // that closes the hole removes it. Its mesh holds nothing but walls, so it shows nothing once
    // its mask is empty, and the removal is that mask change (I9, I10). Until the sink accepts
    // the group the neighbour keeps its wall: the hole is still open (I11).
    let BoundaryDig {
        mut h,
        leaf,
        coarser,
        cell,
    } = boundary_dig();
    for _ in 0..10 {
        h.step();
    }
    let display = |h: &Harness| h.held(GRID).get(&coarser).map(|item| item.display);
    let open = display(&h).expect("the dig shows the coarser neighbour's wall");
    assert!(!open.walls.is_empty());
    let receipt = h.edit(GRID, &edits(cell, IVec3::splat(2), STONE));
    assert!(receipt.class_changes.iter().any(|c| c.key == leaf));
    assert!(!receipt.dirty.contains(&coarser));
    let start = h.sink.log.len();
    let groups = |h: &Harness| -> Vec<Op> {
        let ops = h.sink.log[start..].iter();
        ops.filter(|op| matches!(op, Op::Group { .. }))
            .cloned()
            .collect()
    };
    // A sink without room refuses the group: the frame shows what it showed before.
    let (room, refusals) = (h.sink.max_items, h.sink.refusals);
    h.sink.max_items = 0;
    h.step();
    h.step();
    assert!(h.sink.refusals > refusals, "the sink refused the group");
    assert!(groups(&h).is_empty());
    assert_eq!(display(&h), Some(open), "the wall stays with the open hole");
    h.sink.max_items = room;
    for _ in 0..3 {
        h.step();
    }
    let groups = groups(&h);
    assert_eq!(groups.len(), 1, "one group");
    let Op::Group { removes, .. } = &groups[0] else {
        unreachable!()
    };
    assert!(removes.iter().any(|k| k.lod == coarser));
    assert_eq!(display(&h), None);
    assert_eq!(
        h.streamer.stats().removed_while_drawn,
        0,
        "the streamer reports a hole that nobody can see"
    );
}

#[test]
fn a_failed_build_in_a_group_is_retried() {
    // A build of an edit group fails: the chunk is void (§5.4) and must be built again after
    // its back-off of 1 s, shown in the flush that applies the rebuild.
    let spec = WorldSpec::small();
    let mut h = settled_near(&spec, 0);
    let top = spec.centre.z + spec.half - 1;
    let cell = IVec3::new(132, 70, top - 4);
    let key = LodKey::new(
        0,
        IVec3::new(
            cell.x.div_euclid(32),
            cell.y.div_euclid(32),
            cell.z.div_euclid(32),
        ),
    );
    assert!(
        h.held(GRID)
            .get(&key)
            .is_some_and(|item| item.mesh.regular > 0),
        "{key:?} is shown"
    );
    crate::mock::lock(&h.ctl).fail_once.push(key);
    h.edit(GRID, &edits(cell, IVec3::ONE, BlockStateId::AIR));
    h.step();
    h.step();
    assert!(
        crate::mock::lock(&h.ctl).fail_once.is_empty(),
        "the group built {key:?}"
    );
    assert_eq!(h.streamer.stats().groups_applied, 1);
    assert!(!h.held(GRID).contains_key(&key), "the failed chunk is void");
    let mut back = None;
    for frame in 0..180 {
        h.step();
        if h.held(GRID).contains_key(&key) {
            back = Some(frame);
            break;
        }
    }
    println!(
        "a failed group member is shown again {back:?} frames later (back-off 1 s = 60 frames)"
    );
    let back = back.expect("the failed group member was never rebuilt");
    assert!(back >= 50, "retried before its back-off ({back} frames)");
}

#[test]
fn edit_groups_keep_the_resident_cap() {
    const CAVES: usize = 48;
    // Caves dug into opaque leaves inside the core (walls only, not held) make each of them
    // meshed and turn on the walls of its walls-only neighbours: one receipt inserts many
    // chunks at once. A group whose inserts would carry the resident count over its hard cap
    // (I7) waits until forced merges made room.
    let spec = WorldSpec::small();
    let config = cp_stream::StreamConfig {
        max_resident: 150,
        // A fixed result order gives the dig the same starting cut under load.
        ..crate::mock::test_config(StreamMode::DETERMINISTIC)
    };
    let mut h = Harness::new(config, &[(GRID, spec)], Setup::default());
    // At this camera the settled cut has 48 diggable leaves and their group needs merges.
    let eye = spec.above(-600.0, -400.0, 3.0);
    h.camera(eye, DVec3::new(1.0, 0.0, -0.6), DVec3::ZERO);
    h.settle(3000);
    h.streamer.set_mode(StreamMode::Realtime);
    let resident = h.held(GRID).len();
    let mut caves = Vec::new();
    let mut dug = 0;
    for leaf in h.streamer.cut(GRID) {
        if leaf.held
            || leaf.class != Some(cp_voxel::NodeClass::Opaque)
            || !(1..=3).contains(&leaf.key.level)
        {
            continue;
        }
        // One cell of the leaf's level at its centre.
        let b = leaf.key.aabb_voxels();
        let cell = leaf.key.cell_size();
        let centre = (b.min + b.max) / 2;
        caves.extend(edits(centre, IVec3::splat(cell), BlockStateId::AIR));
        dug += 1;
        if dug == CAVES {
            break;
        }
    }
    assert_eq!(dug, CAVES, "{dug} opaque leaves to dig into");
    h.edit(GRID, &caves);
    let before = h.streamer.stats().groups_applied;
    let mut applied = None;
    let mut peak = 0;
    let mut inserted = 0;
    let start = h.sink.log.len();
    for frame in 0..300 {
        let report = h.step();
        peak = peak.max(report.resident);
        if applied.is_none() && h.streamer.stats().groups_applied > before {
            applied = Some(frame);
            inserted = h.sink.log[start..]
                .iter()
                .map(|op| match op {
                    Op::Group { inserts, .. } => inserts.len(),
                    _ => 0,
                })
                .sum::<usize>();
        }
    }
    println!(
        "{dug} caves next to {resident} resident chunks (cap 150): the group inserted {inserted} \
         chunks {applied:?} frames after the receipt; resident peak {peak}"
    );
    assert!(peak <= 150, "{peak} resident");
    assert!(applied.is_some(), "the group never fitted");
    assert!(
        resident + inserted > 150,
        "the group alone would not exceed the cap ({resident} + {inserted})"
    );
}

#[test]
fn continuous_digging_applies_every_group_in_order() {
    let spec = WorldSpec::small();
    let mut h = settled_near(&spec, 1);
    let top = spec.centre.z + spec.half - 1;
    let mut revisions = Vec::new();
    for i in 0..30 {
        let cell = IVec3::new(120 + 2 * i, 60 + i, top - (i % 3));
        let receipt = h.edit(GRID, &edits(cell, IVec3::splat(2), BlockStateId::AIR));
        revisions.push(receipt.revision);
        h.step();
    }
    for _ in 0..6 {
        h.step();
    }
    let stats = h.streamer.stats();
    println!(
        "30 receipts: {} groups applied, at most {} frames after their receipt",
        stats.groups_applied, stats.group_frames_max
    );
    assert_eq!(stats.groups_applied, 30);
    assert!(stats.group_frames_max <= 2, "{}", stats.group_frames_max);
    assert!(revisions.windows(2).all(|w| w[0] < w[1]));
}
