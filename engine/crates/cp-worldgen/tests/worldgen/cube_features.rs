//! Features of the cube hills (STREAMING.md §4.5, §4.9): trees and landmarks do not depend on
//! the order, the thread or the region asked for; a family region (66³ cells of the children's
//! level) sliced equals the eight padded fills; landmarks are exact on level 0 and kept on every
//! coarser level; the plaza is dry and open and carries the E1 structure set.

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IAabb, IVec3};
use cp_voxel::{BaseSource, chunk_cells, padded_cells, region_index, region_volume};
use cp_worldgen::{CubeHillsSource, Landmark, LandmarkKind, StructureField, StructureKind};

use crate::common::{
    HEIMAT, HEIMAT_SEED, KEYS, LEAVES, LOG, chunk, cube_hills, cube_is_leaves, cube_is_log,
    cube_key,
};

fn r() -> f64 {
    f64::from(HEIMAT.edge / 2)
}

fn o() -> f64 {
    f64::from(HEIMAT.grid_offset)
}

fn fill_region(source: &dyn BaseSource, level: u8, region: IAabb) -> Vec<BlockStateId> {
    let mut cells = vec![BlockStateId::UNCHANGED; region_volume(region)];
    source
        .fill(level, region, &mut cells, &|| false)
        .expect("never cancelled");
    assert!(cells.iter().all(|s| !s.is_unchanged()));
    cells
}

/// The chunk of `level` at the surface of the body point `q` on a face.
fn surface_key(source: &CubeHillsSource, level: u8, q: [f64; 3]) -> LodKey {
    let face = Face::from_dominant_axis(DVec3::from_array(q));
    let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
    let mut p = q;
    p[face.axis()] = q[face.axis()].signum() * (r() + height - 0.5);
    LodKey::containing(
        level,
        (DVec3::from_array(p) + DVec3::splat(o()))
            .floor()
            .as_ivec3(),
    )
}

/// Level-0 surface chunks of `face` whose cells hold trees near the border to the next chunk
/// along the face's first tangent: forest at a chunk border.
fn border_forest(source: &CubeHillsSource, count: usize) -> Vec<(LodKey, IVec3, [f64; 3])> {
    let mut rng = Rng::new(61, 1);
    let mut found = Vec::new();
    let inner = r() - 2000.0;
    for _ in 0..20_000 {
        if found.len() == count {
            break;
        }
        let face = Face::ALL[rng.range_u32(0, 6) as usize];
        let mut q = [0.0; 3];
        q[face.axis()] = if face.is_negative() { -r() } else { r() };
        q[face.u_axis()] = rng.range_f64(-inner, inner);
        q[face.v_axis()] = rng.range_f64(-inner, inner);
        let key = surface_key(source, 0, q);
        let cells = chunk(source, key);
        let mut step = IVec3::ZERO;
        step[face.u_axis()] = 1;
        // Leaves in the last layer of cells before the neighbour along +u.
        let border = (0..cells.len()).filter(|&i| {
            let local = [i % 32, (i / 1024) % 32, (i / 32) % 32];
            local[face.u_axis()] == 31 && cube_is_leaves(cells[i])
        });
        if border.count() >= 4 && cells.iter().any(|&s| cube_is_log(s)) {
            found.push((key, step, q));
        }
    }
    assert_eq!(found.len(), count, "too few forests at chunk borders");
    found
}

#[test]
fn trees_do_not_depend_on_the_generation_order_or_the_region() {
    let source = cube_hills(HEIMAT_SEED);
    for (key, step, _) in border_forest(&source, 6) {
        for level in 0..=3_u8 {
            let a = LodKey::new(level, key.pos >> u32::from(level));
            let b = LodKey::new(level, a.pos + step);
            // Two fresh sources, opposite orders.
            let first = cube_hills(HEIMAT_SEED);
            let (a1, b1) = (chunk(&first, a), chunk(&first, b));
            let second = cube_hills(HEIMAT_SEED);
            let (b2, a2) = (chunk(&second, b), chunk(&second, a));
            assert_eq!(a1, a2, "level {level}");
            assert_eq!(b1, b2, "level {level}");
            // One fill of both chunks together equals the two separate fills.
            let (ca, cb) = (chunk_cells(a), chunk_cells(b));
            let union = IAabb::new(ca.min.min(cb.min), ca.max.max(cb.max));
            let joint = fill_region(&source, level, union);
            for (cells, own) in [(&a1, ca), (&b1, cb)] {
                for y in own.min.y..own.max.y {
                    for z in own.min.z..own.max.z {
                        for x in own.min.x..own.max.x {
                            let cell = IVec3::new(x, y, z);
                            assert_eq!(
                                joint[region_index(union, cell)],
                                cells[region_index(own, cell)],
                                "level {level} {cell}"
                            );
                        }
                    }
                }
            }
            if level == 0 {
                let leaves =
                    |cells: &[BlockStateId]| cells.iter().filter(|&&s| cube_is_leaves(s)).count();
                assert!(leaves(&a1) > 0 && leaves(&b1) > 0);
            }
        }
        // Single columns of cells equal the whole chunk, on levels 0–2.
        for level in 0..=2_u8 {
            let key = LodKey::new(level, key.pos >> u32::from(level));
            let cells = chunk_cells(key);
            let whole = chunk(&source, key);
            let mut rng = Rng::new(62, u64::from(level));
            for _ in 0..24 {
                let column = IVec3::new(
                    cells.min.x + rng.range_u32(0, 32) as i32,
                    cells.min.y,
                    cells.min.z + rng.range_u32(0, 32) as i32,
                );
                let region = IAabb::new(column, column.with_y(cells.max.y) + IVec3::new(1, 0, 1));
                let single = fill_region(&source, level, region);
                for (i, state) in single.iter().enumerate() {
                    let cell = column.with_y(cells.min.y + i as i32);
                    assert_eq!(
                        *state,
                        whole[region_index(cells, cell)],
                        "level {level} {cell}"
                    );
                }
            }
        }
    }
}

#[test]
fn threads_and_orders_give_the_same_chunks() {
    let source = cube_hills(HEIMAT_SEED);
    let (centre, _, _) = border_forest(&source, 1)[0];
    let keys: Vec<LodKey> = (0..27)
        .map(|i| {
            LodKey::new(
                0,
                centre.pos + IVec3::new(i % 3 - 1, (i / 9) - 1, (i / 3) % 3 - 1),
            )
        })
        .collect();
    let reference: Vec<Vec<BlockStateId>> = keys.iter().map(|&key| chunk(&source, key)).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4_usize)
            .map(|thread| {
                let keys = &keys;
                scope.spawn(move || {
                    let source = cube_hills(HEIMAT_SEED);
                    let count = keys.len();
                    let mut out = vec![Vec::new(); count];
                    for step in 0..count {
                        let rotated = (step + 5 * thread) % count;
                        let index = if thread % 2 == 1 {
                            count - 1 - rotated
                        } else {
                            rotated
                        };
                        out[index] = chunk(&source, keys[index]);
                    }
                    out
                })
            })
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap(), reference);
        }
    });
}

/// The family region of `parent`: the cells `[64 · pos − 1, 64 · pos + 65)³` of level
/// `parent.level − 1`.
fn family_region(parent: LodKey) -> IAabb {
    let min = parent.pos * 64 - IVec3::ONE;
    IAabb::new(min, min + IVec3::splat(66))
}

#[test]
fn a_family_region_sliced_equals_eight_padded_fills() {
    let source = cube_hills(HEIMAT_SEED);
    let mut parents = Vec::new();
    // Forests, an edge, a corner, a tower and the plaza, on levels 1–6.
    for (key, _, _) in border_forest(&source, 2) {
        for level in 1..=4_u8 {
            parents.push(LodKey::new(level, key.pos >> u32::from(level)));
        }
    }
    for level in [1_u8, 3, 6] {
        parents.push(surface_key(&source, level, [r(), r(), 1234.0]));
        parents.push(surface_key(&source, level, [-r(), r(), -r()]));
    }
    for landmark in source.landmarks() {
        if matches!(
            landmark.kind,
            LandmarkKind::Tower { height_m: 256 } | LandmarkKind::Plaza
        ) {
            for level in [1_u8, 2, 5] {
                parents.push(LodKey::containing(level, landmark.bounds.max - IVec3::ONE));
            }
        }
    }
    for parent in parents {
        let region = family_region(parent);
        let family = fill_region(&source, parent.level - 1, region);
        for child in parent.children() {
            let padded = padded_cells(child);
            let own = fill_region(&source, child.level, padded);
            let mut i = 0;
            for y in padded.min.y..padded.max.y {
                for z in padded.min.z..padded.max.z {
                    for x in padded.min.x..padded.max.x {
                        let cell = IVec3::new(x, y, z);
                        assert_eq!(
                            family[region_index(region, cell)],
                            own[i],
                            "{parent:?} -> {child:?} {cell}"
                        );
                        i += 1;
                    }
                }
            }
        }
    }
}

#[test]
fn landmarks_are_exact_on_level_zero_and_kept_above() {
    let source = cube_hills(HEIMAT_SEED);
    let landmarks = source.landmarks();
    let towers: Vec<_> = landmarks
        .iter()
        .filter(|l| matches!(l.kind, LandmarkKind::Tower { .. }))
        .collect();
    assert_eq!(towers.len(), 6);
    for tower in &towers {
        assert_eq!(tower.face, Face::PosZ);
        let size = tower.bounds.size();
        assert_eq!((size.x, size.y), (8, 8));
        // Level 0: every voxel of the box is stone (it replaces the terrain).
        let cells = fill_region(&source, 0, tower.bounds);
        assert!(
            cells.iter().all(|&s| cube_key(s) == "test:stone"),
            "{tower:?}"
        );
        // The voxels right above the box are air, beside its top too.
        let top = tower.bounds.max.z;
        let above = IAabb::new(
            tower.bounds.min.with_z(top),
            tower.bounds.max.with_z(top + 4),
        );
        assert!(
            fill_region(&source, 0, above).iter().all(|s| s.is_air()),
            "{tower:?}"
        );
        // Coarser levels: the cell that holds the top voxel is stone (kept, inflated).
        for level in 1..=10_u8 {
            let cell = (tower.bounds.max - IVec3::ONE) >> u32::from(level);
            let state = fill_region(&source, level, IAabb::new(cell, cell + IVec3::ONE))[0];
            assert_eq!(cube_key(state), "test:stone", "{tower:?} level {level}");
        }
    }
    // The structure set on the plaza: logs where the layout puts them, on level 0.
    let logs = landmarks
        .iter()
        .filter(|l| {
            matches!(l.kind, LandmarkKind::Structure(kind) if kind != cp_worldgen::StructureKind::Tree)
        })
        .count();
    assert!(logs >= 4, "{logs}");
    for landmark in landmarks {
        if let LandmarkKind::Structure(kind) = landmark.kind {
            let cells = fill_region(&source, 0, landmark.bounds);
            let log = cells.iter().filter(|&&s| cube_is_log(s)).count();
            assert!(log > 0, "{kind:?}");
        }
    }
    // Landmarks change nothing far from them: a source without them agrees there.
    let plain = crate::common::cube_hills_forest(HEIMAT_SEED);
    let far = surface_key(&source, 0, [r(), -9000.0, 7000.0]);
    assert_eq!(chunk(&source, far), chunk(&plain, far));
}

#[test]
fn trees_end_at_level_three_and_the_far_canopy_takes_over() {
    let source = cube_hills(HEIMAT_SEED);
    let (_, _, q) = border_forest(&source, 1)[0];
    for level in 0..=6_u8 {
        // The chunk that holds the surface of this level at the forest.
        let k = surface_key(&source, level, q);
        let cells = chunk(&source, k);
        let logs = cells.iter().filter(|&&s| cube_is_log(s)).count();
        let leaves = cells.iter().filter(|&&s| cube_is_leaves(s)).count();
        // Trunks are rasterised to level 1, crowns (canopy stand-ins) to level 3, the far canopy
        // from level 4 on.
        if level <= 1 {
            assert!(logs > 0, "level {level}");
        } else {
            assert_eq!(logs, 0, "level {level}");
        }
        assert!(leaves > 0, "level {level}: no leaves in a forest");
    }
}

/// What a cell of the structure set holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Air,
    Log,
    Leaves,
    Other(&'static str),
}

/// A cell of the cube registry as a [`Part`].
fn cube_part(state: BlockStateId) -> Part {
    if state.is_air() {
        Part::Air
    } else if cube_is_log(state) {
        Part::Log
    } else if cube_is_leaves(state) {
        Part::Leaves
    } else {
        Part::Other(cube_key(state))
    }
}

/// A cell of the plane registry (the E1 structure field's) as a [`Part`].
fn plane_part(state: BlockStateId) -> Part {
    match state {
        state if state.is_air() => Part::Air,
        LOG => Part::Log,
        LEAVES => Part::Leaves,
        state => Part::Other(KEYS[state.index()]),
    }
}

/// The cells of `level` whose centres lie in the voxels `[lo, hi)` along one axis, half-open.
fn centred(level: u8, lo: i32, hi: i32) -> (i32, i32) {
    let size = 1_i32 << level;
    // The first cell `c` with `(2c + 1) · 2^L >= 2v`: ceil((2v − 2^L) / 2^(L+1)).
    let first = |v: i32| -((size - 2 * v).div_euclid(2 * size));
    (first(lo), first(hi))
}

fn landmark(source: &CubeHillsSource, kind: LandmarkKind) -> Landmark {
    *source
        .landmarks()
        .iter()
        .find(|landmark| landmark.kind == kind)
        .expect("the landmark exists")
}

/// The plaza of `source` (seed `seed`) on levels `0..=levels`: its top row of cells over the
/// footprint is stone; above it the site (by cell centres) holds exactly the E1 structure
/// field's first copy on levels 0–3 (mapped onto `+Z`: the field's `(x, y, z)` are the lattice
/// `(x, z, y)`) and nothing but air, logs and leaves on the coarser levels; on level 0 every
/// shape has its E1 cells and at least 99 % of the footprint is open above the plaza.
fn check_plaza(source: &CubeHillsSource, e1: &StructureField, levels: u8, seed: u64) {
    let plaza = landmark(source, LandmarkKind::Plaza);
    assert_eq!(plaza.face, Face::PosZ);
    let size = plaza.bounds.size();
    assert_eq!((size.x, size.y), (120, 120), "seed {seed}");
    let top = plaza.bounds.max.z;
    // The top surface lies at least 1 m above the sea (`+Z`'s reference plane: R + o).
    let reference = (HEIMAT.edge / 2) as i32 + HEIMAT.grid_offset;
    assert!(
        f64::from(top - reference) >= HEIMAT.sea_level + 1.0,
        "seed {seed}: the plaza's top lies {} m above the reference surface",
        top - reference
    );
    // Where the field's first copy lies on the plaza.
    let pillar = landmark(source, LandmarkKind::Structure(StructureKind::Pillar));
    let e1_pillar = e1.shapes()[0];
    assert_eq!(e1_pillar.kind, StructureKind::Pillar);
    let offset = IVec3::new(
        pillar.bounds.min.x - e1_pillar.bounds.min.x,
        pillar.bounds.min.y - e1_pillar.bounds.min.z,
        pillar.bounds.min.z - e1_pillar.bounds.min.y,
    );
    assert_eq!(offset.z, top, "seed {seed}: the set stands on the plaza");
    // The site: the plaza's footprint and the structure set.
    let (mut min, mut max) = (plaza.bounds.min, plaza.bounds.max);
    for landmark in source.landmarks() {
        if matches!(landmark.kind, LandmarkKind::Structure(_)) {
            min = min.min(landmark.bounds.min);
            max = max.max(landmark.bounds.max);
        }
    }
    for level in 0..=levels {
        let shift_bits = u32::from(level);
        let (x0, x1) = centred(level, min.x, max.x);
        let (y0, y1) = centred(level, min.y, max.y);
        // The field's cells stand for the first copy only: its second copy lies 43 m further
        // along its z, where the plaza holds nothing.
        let (_, first_copy_end) = centred(level, min.y, offset.y + 40);
        let (px0, px1) = centred(level, plaza.bounds.min.x, plaza.bounds.max.x);
        let (py0, py1) = centred(level, plaza.bounds.min.y, plaza.bounds.max.y);
        // The plaza's top row of cells and the rows up to 16 m above its top.
        let row = (top - 1) >> shift_bits;
        let rows_end = (((top + 16) >> shift_bits) + 1).max(row + 2);
        let region = IAabb::new(IVec3::new(x0, y0, row), IVec3::new(x1, y1, rows_end));
        let cells = fill_region(source, level, region);
        // On levels 0–3 the set lies on whole cells: the field's cells at the same place.
        let exact = level <= 3;
        let reference_cells = exact.then(|| {
            assert!(
                [offset.x, offset.y, offset.z]
                    .iter()
                    .all(|c| c.rem_euclid(8) == 0),
                "seed {seed}: the set is not on the 8 m grid: {offset}"
            );
            let shift = offset >> shift_bits;
            let plane = IAabb::new(
                IVec3::new(x0 - shift.x, row + 1 - shift.z, y0 - shift.y),
                IVec3::new(x1 - shift.x, rows_end - shift.z, first_copy_end - shift.y),
            );
            (plane, fill_region(e1, level, plane), shift)
        });
        let mut open = 0_usize;
        for z in region.min.z..region.max.z {
            for y in region.min.y..region.max.y {
                for x in region.min.x..region.max.x {
                    let cell = IVec3::new(x, y, z);
                    let state = cells[region_index(region, cell)];
                    let part = cube_part(state);
                    let in_plaza = (px0..px1).contains(&x) && (py0..py1).contains(&y);
                    if z == row {
                        if in_plaza {
                            let stone = cube_key(state) == "test:stone";
                            assert!(
                                stone || (!exact && part == Part::Log),
                                "seed {seed} level {level} {cell}: the plaza's top holds {part:?}"
                            );
                        }
                        continue;
                    }
                    if z == row + 1 && in_plaza && part == Part::Air {
                        open += 1;
                    }
                    match &reference_cells {
                        Some((plane, states, shift)) => {
                            let p = IVec3::new(x - shift.x, z - shift.z, y - shift.y);
                            let expected = if y < first_copy_end {
                                plane_part(states[region_index(*plane, p)])
                            } else {
                                Part::Air
                            };
                            assert_eq!(
                                part, expected,
                                "seed {seed} level {level} {cell}: not the E1 structure set"
                            );
                        }
                        None => assert!(
                            matches!(part, Part::Air | Part::Log | Part::Leaves),
                            "seed {seed} level {level} {cell}: {part:?} over the plaza"
                        ),
                    }
                }
            }
        }
        if level == 0 {
            let footprint = (px1 - px0) as usize * (py1 - py0) as usize;
            assert_eq!(footprint, 14_400);
            assert!(
                open * 100 >= footprint * 99,
                "seed {seed}: {open} of {footprint} plaza columns are open above it"
            );
        }
    }
    // Level 0: every shape has the E1 field's cells (pillar 12, wall 16 × 8, beam 7 + 7 + 16,
    // hollow cube 9³ − 7³ logs; the tree a 6 m trunk and its crown).
    let mut logs = std::collections::BTreeMap::new();
    for landmark in source.landmarks() {
        if let LandmarkKind::Structure(kind) = landmark.kind {
            let cells = fill_region(source, 0, landmark.bounds);
            let count = |p: Part| cells.iter().filter(|&&s| cube_part(s) == p).count();
            let entry = logs.entry(kind).or_insert((0, 0));
            entry.0 += count(Part::Log);
            entry.1 += count(Part::Leaves);
        }
    }
    let expected = [
        (StructureKind::Pillar, 12),
        (StructureKind::Wall, 16 * 8),
        (StructureKind::Beam, 7 + 7 + 16),
        (StructureKind::HollowCube, 9 * 9 * 9 - 7 * 7 * 7),
        (StructureKind::Tree, 6),
    ];
    for (kind, count) in expected {
        assert_eq!(logs[&kind].0, count, "seed {seed}: logs of the {kind:?}");
    }
    assert!(logs[&StructureKind::Tree].1 > 100, "seed {seed}: {logs:?}");
}

#[test]
fn the_plaza_is_dry_and_carries_the_structure_set() {
    // Heimat's plaza lies in a bay (H' from −11.8 to +2.7 m over its footprint); other seeds put
    // it into deeper water (2026: down to −24.7 m) or next to higher ground.
    let e1 = StructureField::new(0, crate::common::palette(), &crate::common::flags())
        .expect("valid structure field");
    check_plaza(&cube_hills(HEIMAT_SEED), &e1, 6, HEIMAT_SEED);
    for seed in [42, 7, 99, 2026] {
        check_plaza(&cube_hills(seed), &e1, 3, seed);
    }
}
