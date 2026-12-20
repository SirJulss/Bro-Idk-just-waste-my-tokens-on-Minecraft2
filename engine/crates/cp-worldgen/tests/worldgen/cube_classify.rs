//! Conservative planning of the cube sources (STREAMING.md §4.6, §4.9): `classify`,
//! `subtree_empty`, `height_interval` and the declared shape never contradict `fill`, on 2,000
//! random keys at the surface of faces, edges and corners, in the core and outside the hull;
//! and the flat cube is exact.

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::hash::{Rng, hash_combine};
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_voxel::{BaseSource, NodeClass};
use cp_worldgen::{CubeFlatSource, CubeHillsSource};

use crate::common::{
    HEIMAT, HEIMAT_SEED, chunk, cube_cells, cube_column, cube_flat, cube_height, cube_hills,
    cube_hills_bare, cube_is_ground, cube_is_opaque, cube_key, cube_owner, kiesel_hills,
    thalassa_hills,
};

fn r() -> f64 {
    f64::from(HEIMAT.edge / 2)
}

fn o() -> f64 {
    f64::from(HEIMAT.grid_offset)
}

/// Where a random key lies.
#[derive(Clone, Copy, Debug)]
enum Place {
    Face,
    Edge,
    Corner,
    Core,
    Outside,
}

/// A random key of `place`: around the surface (up to a few chunks above and below it) of a face,
/// an edge or a corner, deep in the core, or outside the hull.
fn random_key(source: &CubeHillsSource, rng: &mut Rng, place: Place) -> LodKey {
    let cube = source.cube();
    let (r, o) = (f64::from(cube.edge / 2), f64::from(cube.grid_offset));
    let level = match rng.range_u32(0, 10) {
        0..=6 => rng.range_u32(0, 6) as u8,
        7 | 8 => rng.range_u32(6, 9) as u8,
        _ => rng.range_u32(9, 11) as u8,
    }
    .min(cube.root_level());
    let extent = f64::from(32_u32 << level);
    let sign = |rng: &mut Rng| if rng.range_u32(0, 2) == 0 { -1.0 } else { 1.0 };
    let axis = rng.range_u32(0, 3) as usize;
    let mut q = [0.0; 3];
    match place {
        Place::Face | Place::Edge | Place::Corner => {
            q[axis] = sign(rng) * r;
            for i in 1..3 {
                q[(axis + i) % 3] = rng.range_f64(-r, r);
            }
            if matches!(place, Place::Edge | Place::Corner) {
                q[(axis + 1) % 3] = sign(rng) * r;
            }
            if matches!(place, Place::Corner) {
                q[(axis + 2) % 3] = sign(rng) * r;
            }
            let face = Face::from_dominant_axis(DVec3::from_array(q));
            let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
            // Push the surface coordinates out to the surface, then up to ±2 chunks further.
            let shift = rng.range_f64(-2.0, 2.0) * extent;
            for c in &mut q {
                if c.abs() >= r {
                    *c = c.signum() * (r + height + shift);
                }
            }
        }
        Place::Core => {
            for c in &mut q {
                *c = rng.range_f64(-0.6, 0.6) * r;
            }
        }
        Place::Outside => {
            for c in &mut q {
                *c = rng.range_f64(-1.0, 1.0) * r;
            }
            q[axis] = sign(rng) * (r + rng.range_f64(1000.0, 11_000.0));
        }
    }
    let voxel = (DVec3::from_array(q) + DVec3::splat(o)).floor().as_ivec3();
    LodKey::containing(level, voxel)
}

/// The first node with a cell among `key` and three chains of its descendants down to level 0: a
/// key that `subtree_empty` calls empty has none.
fn filled_descendant(source: &dyn BaseSource, key: LodKey) -> Option<LodKey> {
    let filled = |node: LodKey| chunk(source, node).iter().any(|s| !s.is_air());
    if filled(key) {
        return Some(key);
    }
    for chain in 0..3_u64 {
        let mut node = key;
        while node.level > 0 {
            let octant = if chain == 0 {
                0
            } else {
                (hash_combine(chain, u64::from(node.level)) % 8) as usize
            };
            node = node.children()[octant];
            if filled(node) {
                return Some(node);
            }
        }
    }
    None
}

#[derive(Debug, Default)]
struct Counts {
    empty: usize,
    opaque: usize,
    mixed: usize,
    shape_empty: usize,
    shape_opaque: usize,
    subtree: usize,
}

impl Counts {
    fn add(&mut self, other: &Self) {
        self.empty += other.empty;
        self.opaque += other.opaque;
        self.mixed += other.mixed;
        self.shape_empty += other.shape_empty;
        self.shape_opaque += other.shape_opaque;
        self.subtree += other.subtree;
    }
}

fn check_class(source: &dyn BaseSource, key: LodKey, counts: &mut Counts) {
    let mut errors = Vec::new();
    contradictions(source, key, counts, &mut errors);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// Adds every answer of `source` on `key` that its cells contradict to `errors`.
fn contradictions(
    source: &dyn BaseSource,
    key: LodKey,
    counts: &mut Counts,
    errors: &mut Vec<String>,
) {
    let cells = chunk(source, key);
    let all_air = cells.iter().all(|s| s.is_air());
    let all_opaque = cells.iter().all(|&s| cube_is_opaque(s));
    match source.classify(key) {
        NodeClass::Empty => {
            counts.empty += 1;
            if !all_air {
                errors.push(format!("{key:?} classified Empty holds a cell"));
            }
        }
        NodeClass::Opaque => {
            counts.opaque += 1;
            if !all_opaque {
                errors.push(format!("{key:?} classified Opaque holds a non-opaque cell"));
            }
        }
        NodeClass::Mixed => counts.mixed += 1,
    }
    match source.shape().and_then(|shape| shape.class_of(key)) {
        Some(NodeClass::Empty) => {
            counts.shape_empty += 1;
            if !all_air {
                errors.push(format!("{key:?}: the hull calls it empty"));
            }
        }
        Some(NodeClass::Opaque) => {
            counts.shape_opaque += 1;
            if !all_opaque {
                errors.push(format!("{key:?}: the core calls it opaque"));
            }
        }
        _ => {}
    }
    if source.subtree_empty(key) {
        counts.subtree += 1;
        if let Some(node) = filled_descendant(source, key) {
            errors.push(format!(
                "{key:?} is subtree-empty but {node:?} holds a cell"
            ));
        }
    }
}

/// The 2,000 random keys of the planning tests (STREAMING.md §4.9): at the surface of faces,
/// edges and corners, in the core and outside the hull. They depend on the field only, not on
/// the features.
fn planning_keys(source: &CubeHillsSource) -> Vec<LodKey> {
    let places = [
        (Place::Face, 600),
        (Place::Edge, 500),
        (Place::Corner, 300),
        (Place::Core, 300),
        (Place::Outside, 300),
    ];
    let mut rng = Rng::new(51, 1);
    let mut keys = Vec::new();
    for (place, count) in places {
        for _ in 0..count {
            keys.push(random_key(source, &mut rng, place));
        }
    }
    assert_eq!(keys.len(), 2000);
    keys
}

#[test]
fn cube_planning_never_contradicts_the_fill() {
    let full = cube_hills(HEIMAT_SEED);
    let bare = cube_hills_bare(HEIMAT_SEED);
    let keys = planning_keys(&full);
    let counts = std::thread::scope(|scope| {
        let workers = 6;
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let (keys, full, bare) = (&keys, &full, &bare);
                scope.spawn(move || {
                    let mut counts = [Counts::default(), Counts::default()];
                    for &key in keys.iter().skip(w).step_by(workers) {
                        check_class(full, key, &mut counts[0]);
                        check_class(bare, key, &mut counts[1]);
                    }
                    counts
                })
            })
            .collect();
        let mut total = Counts::default();
        for handle in handles {
            for c in handle.join().unwrap() {
                total.empty += c.empty;
                total.opaque += c.opaque;
                total.mixed += c.mixed;
                total.shape_empty += c.shape_empty;
                total.shape_opaque += c.shape_opaque;
                total.subtree += c.subtree;
            }
        }
        total
    });
    // Both sources together: every answer occurs often.
    assert!(
        counts.empty > 400 && counts.opaque > 400 && counts.mixed > 400,
        "{counts:?}"
    );
    assert!(
        counts.shape_empty > 200 && counts.shape_opaque > 200 && counts.subtree > 400,
        "{counts:?}"
    );
}

/// The keys of the distant columns' planning test on `source`'s body: the planning keys, and for
/// 80 random places at a face, an edge and a corner on each level from 4 (the first one
/// `render_cover` changes) to the root the first chunk outwards that `cover` calls Empty and the
/// first one inwards that it calls Opaque. A margin that is half a cell short shows only there,
/// and only where the ground ends within a cell of the chunk's border.
fn cover_keys(source: &CubeHillsSource, cover: &dyn BaseSource) -> Vec<LodKey> {
    let mut keys = planning_keys(source);
    let cube = source.cube();
    let mut rng = Rng::new(51, 2);
    let mut left = vec![[80_u32; 3]; usize::from(cube.root_level()) + 1];
    while left[4..].iter().flatten().any(|&n| n > 0) {
        for (i, place) in [Place::Face, Place::Edge, Place::Corner]
            .into_iter()
            .enumerate()
        {
            let key = random_key(source, &mut rng, place);
            let n = &mut left[usize::from(key.level)][i];
            if key.level < 4 || *n == 0 {
                continue;
            }
            *n -= 1;
            let b = key.aabb_voxels().as_daabb();
            let out = Face::from_dominant_axis(b.center() - DVec3::splat(cube.grid_offset.into()));
            for (wanted, step) in [
                (NodeClass::Empty, out.normal()),
                (NodeClass::Opaque, -out.normal()),
            ] {
                let reached = (0..6)
                    .map(|i| LodKey::new(key.level, key.pos + step * i))
                    .find(|&key| cover.classify(key) == wanted);
                keys.extend(reached);
            }
        }
    }
    keys
}

#[test]
fn cover_planning_never_contradicts_the_fill() {
    // The distant columns (`render_cover`, UNIVERSUM L29) change `fill` from level 4 on: the
    // streamer plans with their classes, their shell and `subtree_empty` (STREAMING.md §4.6),
    // which therefore must hold for their cells, on every body whose surface the routes meet.
    for (name, source) in [
        ("Heimat", cube_hills(HEIMAT_SEED)),
        ("Kiesel", kiesel_hills()),
        (
            "Kiesel with dry impacts",
            crate::common::kiesel_impacts(true),
        ),
        ("Thalassa", thalassa_hills()),
    ] {
        let cover = source.render_cover();
        let keys = cover_keys(&source, &cover);
        let workers = 6;
        // Every contradiction, not only the first one.
        let (counts, errors) = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..workers)
                .map(|w| {
                    let (keys, cover) = (&keys, &cover);
                    scope.spawn(move || {
                        let (mut counts, mut errors) = (Counts::default(), Vec::new());
                        for &key in keys.iter().skip(w).step_by(workers) {
                            contradictions(cover, key, &mut counts, &mut errors);
                        }
                        (counts, errors)
                    })
                })
                .collect();
            let (mut total, mut all) = (Counts::default(), Vec::new());
            for handle in handles {
                let (c, errors) = handle.join().expect("a worker panicked");
                total.add(&c);
                all.extend(errors);
            }
            (total, all)
        });
        assert!(
            errors.is_empty(),
            "{name}: {} contradictions:\n{}",
            errors.len(),
            errors.join("\n")
        );
        // Every answer occurs often.
        assert!(
            counts.empty > 200 && counts.opaque > 200 && counts.mixed > 200,
            "{name}: {counts:?}"
        );
        assert!(
            counts.shape_empty > 100 && counts.shape_opaque > 100 && counts.subtree > 200,
            "{name}: {counts:?}"
        );
    }
}

#[test]
fn planning_never_contradicts_the_fill_around_the_landmarks() {
    // The landmarks' boxes, the structure tree and the clearing of the plaza's site: chunks
    // around the towers, the fins and the plaza's centre and corners, from below their tops up
    // through the cleared column over the plaza (it reaches above the highest terrain), on
    // levels 0–10.
    let source = cube_hills(HEIMAT_SEED);
    let mut keys = std::collections::BTreeSet::new();
    for landmark in source.landmarks() {
        let (min, max) = (landmark.bounds.min, landmark.bounds.max);
        let columns = match landmark.kind {
            cp_worldgen::LandmarkKind::Plaza => vec![
                (min + max) / 2,
                min,
                IVec3::new(max.x - 1, min.y, 0),
                IVec3::new(min.x, max.y - 1, 0),
                max - IVec3::ONE,
            ],
            cp_worldgen::LandmarkKind::Structure(_) => continue,
            _ => vec![(min + max) / 2],
        };
        for column in columns {
            for level in 0..=10_u8 {
                let size = 32 << level;
                for step in [-2, -1, 0, 1, 2, 4, 8, 16, 31] {
                    for (dx, dy) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
                        let voxel = IVec3::new(
                            column.x + dx * size,
                            column.y + dy * size,
                            max.z + step * size,
                        );
                        keys.insert(LodKey::containing(level, voxel));
                    }
                }
            }
        }
    }
    let keys: Vec<LodKey> = keys.into_iter().collect();
    assert!(keys.len() > 1000, "{}", keys.len());
    let counts = std::thread::scope(|scope| {
        let workers = 6;
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let (keys, source) = (&keys, &source);
                scope.spawn(move || {
                    let mut counts = Counts::default();
                    for &key in keys.iter().skip(w).step_by(workers) {
                        check_class(source, key, &mut counts);
                    }
                    counts
                })
            })
            .collect();
        let mut total = Counts::default();
        for handle in handles {
            let c = handle.join().expect("a worker panicked");
            total.empty += c.empty;
            total.opaque += c.opaque;
            total.mixed += c.mixed;
            total.subtree += c.subtree;
        }
        total
    });
    assert!(
        counts.empty > 100 && counts.opaque > 100 && counts.mixed > 100 && counts.subtree > 100,
        "{counts:?}"
    );
}

/// Checks `height_interval` on `key` of the bare `source`, per owner face: the interval of the
/// key's footprint holds the surface of every owned column, and the cells below it are ground,
/// above it not. Returns the columns and the cells checked.
fn check_intervals(source: &CubeHillsSource, key: LodKey) -> (usize, usize) {
    let level = key.level;
    let cells = chunk(source, key);
    let mut checked = (0, 0);
    for face in Face::ALL {
        let owned: Vec<([i64; 3], BlockStateId)> = cube_cells(key)
            .zip(cells.iter().copied())
            .filter(|&(cell, _)| cube_owner(level, cell) == face)
            .collect();
        if owned.is_empty() {
            continue;
        }
        // The distinct owned columns (chart coordinates, m).
        let mut columns: Vec<(f64, f64)> = owned
            .iter()
            .map(|&(cell, _)| cube_column(level, face, cell))
            .collect();
        columns.sort_by(|p, q| p.0.total_cmp(&q.0).then(p.1.total_cmp(&q.1)));
        columns.dedup();
        let range = |values: &mut dyn Iterator<Item = f64>| {
            values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                (cp_core::det::min(lo, v), cp_core::det::max(hi, v))
            })
        };
        let (lo_a, hi_a) = range(&mut columns.iter().map(|c| c.0));
        let (lo_b, hi_b) = range(&mut columns.iter().map(|c| c.1));
        let (lo, hi) = source.height_interval(level, face, [lo_a, hi_a], [lo_b, hi_b]);
        for &(a, b) in &columns {
            let h = source.surface_height_at(level, face, a, b);
            assert!(
                lo <= h && h <= hi,
                "{key:?} {face:?} ({a}, {b}): {h} not in [{lo}, {hi}]"
            );
        }
        for &(cell, state) in &owned {
            let t = cube_height(level, face, cell);
            if t < lo {
                // Ground, or under the sea the column's last cell below the sea level, which is
                // water on every level (generator version 3).
                let size = f64::from(1_u32 << level);
                let sea = HEIMAT.sea_level;
                let water_top = t < sea && t + size >= sea && cube_key(state) == "test:water";
                assert!(
                    cube_is_ground(state) || water_top,
                    "{key:?} {cell:?}: below {lo} but not ground"
                );
            }
            if t >= hi {
                assert!(
                    !cube_is_ground(state),
                    "{key:?} {cell:?}: above {hi} but ground"
                );
            }
        }
        checked.0 += columns.len();
        checked.1 += owned.len();
    }
    checked
}

#[test]
fn height_intervals_hold_the_columns_and_the_cells() {
    // The 2,000 keys of the planning test above (they depend on the field only).
    let source = cube_hills_bare(HEIMAT_SEED);
    let keys = planning_keys(&source);
    assert_eq!(keys, planning_keys(&cube_hills(HEIMAT_SEED)));
    let (columns, cells) = std::thread::scope(|scope| {
        let workers = 6;
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let (keys, source) = (&keys, &source);
                scope.spawn(move || {
                    let mut checked = (0, 0);
                    for &key in keys.iter().skip(w).step_by(workers) {
                        let (columns, cells) = check_intervals(source, key);
                        checked.0 += columns;
                        checked.1 += cells;
                    }
                    checked
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("a worker panicked"))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
    });
    // Every key holds 32³ cells and 32² columns of some owner.
    assert_eq!(cells, 2000 * 32 * 32 * 32);
    assert!(columns >= 2000 * 32 * 32, "{columns}");
}

#[test]
fn the_flat_cube_is_exact() {
    let flat: CubeFlatSource = cube_flat();
    let source = cube_hills(HEIMAT_SEED);
    let mut rng = Rng::new(53, 1);
    let mut counts = [0_usize; 3];
    for i in 0..600 {
        let place = [
            Place::Face,
            Place::Edge,
            Place::Corner,
            Place::Core,
            Place::Outside,
        ][i % 5];
        let key = random_key(&source, &mut rng, place);
        let cells = chunk(&flat, key);
        let expected = if cells.iter().all(|s| s.is_air()) {
            NodeClass::Empty
        } else if cells.iter().all(|&s| cube_is_opaque(s)) {
            NodeClass::Opaque
        } else {
            NodeClass::Mixed
        };
        assert_eq!(flat.classify(key), expected, "{key:?}");
        counts[expected as usize] += 1;
        if let Some(class) = flat.shape().and_then(|shape| shape.class_of(key)) {
            assert_eq!(class, expected, "{key:?}: shape");
        }
        if flat.subtree_empty(key) {
            assert_eq!(
                filled_descendant(&flat, key),
                None,
                "{key:?} is subtree-empty"
            );
        } else if key.level <= 2 {
            // Exact: some level-0 descendant holds a cell.
            let any = |key: LodKey| -> bool {
                let mut stack = vec![key];
                while let Some(node) = stack.pop() {
                    if node.level == 0 {
                        if chunk(&flat, node).iter().any(|s| !s.is_air()) {
                            return true;
                        }
                    } else {
                        stack.extend(node.children());
                    }
                }
                false
            };
            assert!(
                any(key),
                "{key:?}: not subtree-empty but every descendant is air"
            );
        }
    }
    assert!(counts.iter().all(|&c| c > 50), "{counts:?}");
    // The surface of every face lies at 3.5 m: the top ground voxel of a face centre column has
    // its centre 2.5 m above the reference plane on every face.
    for face in Face::ALL {
        let mut q = [0.0_f64; 3];
        q[face.axis()] = if face.is_negative() { -r() } else { r() };
        let lattice = |t: f64| {
            let mut p = q;
            p[face.axis()] = q[face.axis()].signum() * (r() + t);
            (DVec3::from_array(p) + DVec3::splat(o()))
                .floor()
                .as_ivec3()
        };
        let top = lattice(2.5);
        let above = lattice(3.5);
        let key = LodKey::containing(0, top);
        let cells = chunk(&flat, key);
        let index = |v: IVec3| {
            let local = v - key.pos * 32;
            (local.x + local.z * 32 + local.y * 1024) as usize
        };
        assert!(cube_is_ground(cells[index(top)]), "{face:?}");
        if LodKey::containing(0, above) == key {
            assert!(cells[index(above)].is_air(), "{face:?}");
        }
    }
}

#[test]
fn forest_tops_are_never_called_opaque() {
    // On the far canopy's levels (4 to the root) a forest column's top cell is leaves, even a
    // cell deep below the surface on the coarse levels (R8 steps of up to a cell): no such cell
    // may lie strictly inside the declared core, and neither `classify` nor the core may call
    // its chunk Opaque. Chunks at forest surfaces and the chunks below them.
    let source = cube_hills(HEIMAT_SEED);
    let core = source.shape().expect("declared").core;
    let strictly_inside = |level: u8, cell: [i64; 3]| {
        (0..3).all(|axis| {
            // Doubled centres are integers on every level.
            let centre2 = (2 * cell[axis] + 1) << level;
            2 * i64::from(core.min[axis]) < centre2 && centre2 < 2 * i64::from(core.max[axis])
        })
    };
    let mut rng = Rng::new(54, 1);
    let inner = r() - 2000.0;
    let (mut forests, mut deep) = (0, 0);
    for _ in 0..3000 {
        let level = rng.range_u32(4, 11) as u8;
        let face = Face::ALL[rng.range_u32(0, 6) as usize];
        let mut q = [0.0; 3];
        q[face.axis()] = if face.is_negative() { -r() } else { r() };
        q[face.u_axis()] = rng.range_f64(-inner, inner);
        q[face.v_axis()] = rng.range_f64(-inner, inner);
        let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
        let mut p = q;
        p[face.axis()] = q[face.axis()].signum() * (r() + height - 0.5);
        let voxel = (DVec3::from_array(p) + DVec3::splat(o()))
            .floor()
            .as_ivec3();
        let key = LodKey::containing(level, voxel);
        let mut below = key;
        below.pos -= face.normal();
        for key in [key, below] {
            let cells = chunk(&source, key);
            let mut leaves = 0;
            for (cell, &state) in cube_cells(key).zip(&cells) {
                if crate::common::cube_is_leaves(state) {
                    leaves += 1;
                    assert!(
                        !strictly_inside(level, cell),
                        "{key:?} {cell:?}: leaves in the core"
                    );
                    let owner = cube_owner(level, cell);
                    deep += usize::from(cube_height(level, owner, cell) < -75.0);
                }
            }
            if leaves == 0 {
                continue;
            }
            forests += 1;
            assert_ne!(source.classify(key), NodeClass::Opaque, "{key:?}");
            let shape = source.shape().and_then(|shape| shape.class_of(key));
            assert_ne!(shape, Some(NodeClass::Opaque), "{key:?}");
        }
    }
    assert!(forests > 300, "{forests}");
    // Leaves deeper than the field's lowest bound (−74 m) occur: the case the core must avoid.
    assert!(deep > 0, "{deep}");
}
