//! LOD consistency of the cube hills (STREAMING.md §4.9, contract §5.1): `fill(parent)` against
//! the parent downsampled from its eight generated children by the normative rule, for parents
//! in face interiors, on edges and on corners, levels 1–10, seeds 14159 and 42, at least 14
//! parents per region type, level and seed where the cube has that many (it has 8 corners, and
//! on level 10, its root level, 8 chunks in all), counted per level.
//!
//! Measured per parent chunk, with the plane limits (`lod.rs`):
//! - **surface offset** along the owner normal: per owner column (the cells of one face's chart
//!   column inside the chunk), the difference between the outermost ground cell of the
//!   generated and of the downsampled parent, in coarse cells; at most 1. Without trees the same
//!   for the outermost non-air cell (water included).
//! - **differing cells** ≤ 7 % and **class mismatch** ≤ 3.5 % worst, ≤ 1.2 % mean.
//!
//! # Flat surfaces (STREAMING.md R8)
//! The downsample fills a parent cell with four of eight children filled, the point rule only
//! when its centre lies below the surface: wherever the surface lies within a quarter coarse cell
//! below a parent's centre (`t_c − 2^L / 4 < H ≤ t_c`) the parent is air but its downsample is
//! filled, and the generated top ground cell below it (surface layer) becomes an inner cell of
//! the downsample (another material). On terrain that varies this touches about a quarter of the
//! columns; on a surface that is exactly flat it touches a whole row or nothing, depending on
//! where the flat height lies on the cell grid. The plane limits were pinned with that worst
//! case alone in a chunk ("flat ground at an unlucky height differs in two rows", `lod.rs`). The
//! cube has exactly flat surfaces next to ordinary terrain in one chunk: the sea, the land
//! bridge's flats at the reference surface, and the caps beyond corners (all three faces evaluate
//! the corner point there); Heimat's odd reference heights `Z_F = R ± o` put the sea level into
//! such a band on every level for one face sign (positive faces: levels 1, 4, 6, 8, 10; negative
//! faces: 1, 3, 5, 7, 9), and on the coarse levels the land of a whole face lies in that band
//! too (on level 10 the band is 256 m deep). Mismatches of exactly this rounding are counted
//! apart as `quantised`: generated air and downsampled water with the sea level in the row's
//! band; generated air and downsampled ground where all four child columns' surfaces lie in the
//! row's band and the column is flat (bit-identical child surfaces) or the row is the sea
//! level's; and below such a row the material of the cell right under it (the generated top
//! cell, an inner cell of the downsample). Ordinary quantisation of varying terrain (child
//! surfaces outside the band, any other row) is not exempt, as in the plane test. At most two
//! quantised cells per owner column and two rows per owner face; every other cell is held to
//! the plane limits, so the plain shares stay within the limits plus the quantised share.
//!
//! Forest parents of level 4 compare the far canopy with the downsampled canopy stand-ins of
//! level 3: the top of the vegetation agrees within one coarse cell.

use std::collections::BTreeMap;

use cp_core::block::LodClass;
use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_voxel::chunk_cells;
use cp_worldgen::{CubeHillsSource, TREE_CANOPY_MAX_LEVEL};

use crate::common::{
    HEIMAT, HEIMAT_SEED, chunk, cube_class, cube_downsampled, cube_hills, cube_hills_bare,
    cube_hills_forest, cube_is_ground, cube_is_leaves, cube_key,
};

const MAX_DIFFERING: f64 = 0.07;
const MAX_CLASS_MISMATCH: f64 = 0.035;
const MAX_MEAN_CLASS_MISMATCH: f64 = 0.012;
/// One full row of a chunk.
const ROW: f64 = 1.0 / 32.0;
/// Parents per region type, level and seed.
const PARENTS: usize = 14;

/// Where a parent lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Region {
    Interior,
    Edge,
    Corner,
}

#[derive(Clone, Copy, Debug, Default)]
struct Comparison {
    /// Share of differing cells, the quantised ones excepted.
    differing: f64,
    /// Share of class mismatches, the quantised ones excepted.
    class_mismatch: f64,
    /// Share of the quantised cells, and the most they may be: two rows per owner face.
    quantised: f64,
    quantised_limit: f64,
    /// The most quantised cells in one owner column (at most two: the band row and the cell
    /// below it).
    quantised_per_column: u32,
    /// The plain shares, quantised cells included (at most the limits plus the quantised
    /// share).
    raw_differing: f64,
    raw_class_mismatch: f64,
    ground_offset: i64,
    /// The offset of the ground alone, the sea floor under the water included.
    floor_offset: i64,
    top_offset: i64,
}

fn r() -> f64 {
    f64::from(HEIMAT.edge / 2)
}

fn o() -> f64 {
    f64::from(HEIMAT.grid_offset)
}

/// The owner face of the lattice cell `cell` of `level`.
fn owner(level: u8, cell: [i64; 3]) -> Face {
    let q = |k: i64| (k as f64 + 0.5) * f64::from(1_u32 << level) - o();
    Face::from_dominant_axis(DVec3::new(q(cell[0]), q(cell[1]), q(cell[2])))
}

/// The height index of `cell` along the normal of `face` (mirrored on negative faces).
fn height_index(face: Face, cell: [i64; 3]) -> i64 {
    if face.is_negative() {
        -cell[face.axis()] - 1
    } else {
        cell[face.axis()]
    }
}

/// The height `t` (m) of the centre of `cell` above the reference plane of its owner `face`.
fn height_of(level: u8, face: Face, cell: [i64; 3]) -> f64 {
    let s = if face.is_negative() { -1.0 } else { 1.0 };
    let q = (cell[face.axis()] as f64 + 0.5) * f64::from(1_u32 << level) - o();
    s * q - r()
}

/// The lattice cells of the chunk `key` in fill order.
fn cells_of(key: LodKey) -> impl Iterator<Item = [i64; 3]> {
    let region = chunk_cells(key);
    (region.min.y..region.max.y).flat_map(move |y| {
        (region.min.z..region.max.z).flat_map(move |z| {
            (region.min.x..region.max.x).map(move |x| [i64::from(x), i64::from(y), i64::from(z)])
        })
    })
}

/// Per owner column `(face, k_u, k_v)` of the chunk `key`, the outermost cell (largest height
/// index along the owner's normal) that satisfies `keep`, or `None`, and the column's lowest
/// owned height index.
fn tops(
    key: LodKey,
    cells: &[BlockStateId],
    keep: impl Fn(BlockStateId) -> bool,
) -> BTreeMap<(usize, i64, i64), (Option<i64>, i64)> {
    let mut tops = BTreeMap::new();
    for (cell, &state) in cells_of(key).zip(cells) {
        let face = owner(key.level, cell);
        let height = height_index(face, cell);
        let column = (face.index(), cell[face.u_axis()], cell[face.v_axis()]);
        let entry = tops.entry(column).or_insert((None, i64::MAX));
        entry.1 = entry.1.min(height);
        if keep(state) {
            entry.0 = Some(entry.0.map_or(height, |top: i64| top.max(height)));
        }
    }
    tops
}

/// The largest difference of the outermost kept cells per owner column; a column with kept
/// cells in one chunk only counts from one below its lowest cell (the plane test counts from
/// −1).
fn max_offset(
    key: LodKey,
    a: &[BlockStateId],
    b: &[BlockStateId],
    keep: impl Fn(BlockStateId) -> bool + Copy,
) -> i64 {
    let (ta, tb) = (tops(key, a, keep), tops(key, b, keep));
    ta.iter()
        .map(|(column, &(top, bottom))| {
            let other = tb.get(column).and_then(|entry| entry.0);
            match (top, other) {
                (Some(x), Some(y)) => (x - y).abs(),
                (None, None) => 0,
                (Some(x), None) | (None, Some(x)) => x - bottom + 1,
            }
        })
        .max()
        .unwrap_or(0)
}

/// The surfaces `H'` of the four child columns (level `level − 1`) of the owner column
/// `(face, x, z)` of a parent of `level`.
fn child_heights(source: &CubeHillsSource, level: u8, (face, x, z): (Face, i64, i64)) -> [f64; 4] {
    let child = level - 1;
    let size = f64::from(1_u32 << child);
    let column = |k: i64| (k as f64 + 0.5) * size - o();
    [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(i, j)| {
        let (a, b) = (column(2 * x + i), column(2 * z + j));
        source.surface_height_at(child, face, a, b)
    })
}

fn compare(source: &CubeHillsSource, key: LodKey) -> Comparison {
    let generated = chunk(source, key);
    let down = cube_downsampled(source, key);
    let total = generated.len() as f64;
    let level = key.level;
    let quarter = f64::from(1_u32 << level) / 4.0;
    let (mut differing, mut classes, mut quantised_cells) = (0_u32, 0_u32, 0_u32);
    let mut quantised_classes = 0_u32;
    let mut owners = [false; 6];
    let mut children: BTreeMap<(usize, i64, i64), [f64; 4]> = BTreeMap::new();
    let mut per_column: BTreeMap<(usize, i64, i64), u32> = BTreeMap::new();
    let sea = HEIMAT.sea_level;
    // A surface at `s` lies in the band of the row with the centre `t` when the downsample's
    // four-of-eight rule rounds the parent cell up there: `s` within the quarter cell below `t`.
    let band = |t: f64, s: f64| t - quarter < s && s <= t;
    for ((cell, &g), &d) in cells_of(key).zip(&generated).zip(&down) {
        let face = owner(level, cell);
        owners[face.index()] = true;
        if g == d {
            continue;
        }
        let column = (face, cell[face.u_axis()], cell[face.v_axis()]);
        let heights = *children
            .entry((face.index(), column.1, column.2))
            .or_insert_with(|| child_heights(source, level, column));
        // The row at `t` is rounded up by the surface itself: all four child surfaces lie in its
        // band, and the column is flat (bit-identical child surfaces: the land bridge's flats,
        // the caps beyond corners) or the row is the sea level's (on coarse levels the land of
        // a whole face lies in that band).
        let rounded = |t: f64| {
            let flat = heights.iter().all(|h| h.to_bits() == heights[0].to_bits());
            heights.iter().all(|&h| band(t, h)) && (flat || band(t, sea))
        };
        let t = height_of(level, face, cell);
        let class_differs = cube_class(g) != cube_class(d);
        let quantised = if class_differs {
            // Air rounded up to water at the sea level, or to ground by its own surface; or
            // the water that a sea column keeps on its last cell below the sea level
            // (generator version 3) where the downsample rounds the children's shallow floor
            // up to ground.
            let size = f64::from(1_u32 << level);
            (cube_class(g) == LodClass::Empty
                && ((cube_key(d) == "test:water" && band(t, sea))
                    || (cube_is_ground(d) && rounded(t))))
                || (cube_key(g) == "test:water" && cube_is_ground(d) && t < sea && t + size >= sea)
        } else {
            // The top cell right below a row rounded up by the surface: the surface layer, an
            // inner cell of the downsample.
            cube_is_ground(g) && cube_is_ground(d) && rounded(t + 4.0 * quarter)
        };
        if quantised {
            quantised_cells += 1;
            quantised_classes += u32::from(class_differs);
            *per_column
                .entry((face.index(), column.1, column.2))
                .or_default() += 1;
        } else {
            differing += 1;
            classes += u32::from(class_differs);
        }
    }
    let filled = |state| cube_class(state) != LodClass::Empty;
    // From level 4 on the far canopy is the forests' surface layer (leaves on the column's top
    // cell), so the surface is ground or leaves there; below, trees grow into the air above the
    // ground and the surface is the ground alone (as in the plane test).
    // Under the sea the water is the surface layer on every level (generator version 3: a sea
    // column's last cell below the sea level is water, so that shallow seas stay seas on the
    // coarse levels), so the surface is ground, canopy or water. The ground alone is checked
    // as the floor: the water cell on top takes at most one more cell of it.
    let canopy = level > TREE_CANOPY_MAX_LEVEL;
    let floor = move |state| cube_is_ground(state) || (canopy && cube_is_leaves(state));
    let surface = move |state| floor(state) || cube_key(state) == "test:water";
    Comparison {
        differing: f64::from(differing) / total,
        class_mismatch: f64::from(classes) / total,
        quantised: f64::from(quantised_cells) / total,
        quantised_limit: 2.0 * ROW * owners.iter().filter(|&&owned| owned).count() as f64,
        quantised_per_column: per_column.values().copied().max().unwrap_or(0),
        raw_differing: f64::from(differing + quantised_cells) / total,
        raw_class_mismatch: f64::from(classes + quantised_classes) / total,
        ground_offset: max_offset(key, &generated, &down, surface),
        floor_offset: max_offset(key, &generated, &down, floor),
        top_offset: max_offset(key, &generated, &down, filled),
    }
}

/// The lattice voxel just below the surface of `level` at the body point `q` on the cube's
/// surface: every coordinate on the surface (`|c| = R`) pushed out by `H'`.
fn surface_voxel(source: &CubeHillsSource, level: u8, q: DVec3) -> IVec3 {
    let face = Face::from_dominant_axis(q);
    let height = source.surface_height_at(level, face, q[face.u_axis()], q[face.v_axis()]);
    let lift = |c: f64| {
        if c.abs() >= r() {
            c.signum() * (r() + height - 0.5)
        } else {
            c
        }
    };
    (DVec3::new(lift(q.x), lift(q.y), lift(q.z)) + DVec3::splat(o()))
        .floor()
        .as_ivec3()
}

/// Distinct parent keys of `level` holding the surface: in face interiors, on edges, on corners.
fn parents(source: &CubeHillsSource, region: Region, level: u8, seed: u64) -> Vec<LodKey> {
    let mut rng = Rng::new(seed, u64::from(level) * 3 + region as u64);
    let r = r();
    let mut keys = Vec::new();
    for i in 0..PARENTS * 4 {
        if keys.len() == PARENTS {
            break;
        }
        let sign = |rng: &mut Rng| if rng.range_u32(0, 2) == 0 { -1.0 } else { 1.0 };
        let axis = i % 3;
        let mut q = [0.0; 3];
        match region {
            Region::Interior => {
                let inner = r - det::min(4096.0, r * 0.4);
                q[axis] = sign(&mut rng) * r;
                q[(axis + 1) % 3] = rng.range_f64(-inner, inner);
                q[(axis + 2) % 3] = rng.range_f64(-inner, inner);
            }
            Region::Edge => {
                q[axis] = sign(&mut rng) * r;
                q[(axis + 1) % 3] = sign(&mut rng) * r;
                q[(axis + 2) % 3] = rng.range_f64(-0.9 * r, 0.9 * r);
            }
            Region::Corner => {
                for c in &mut q {
                    *c = sign(&mut rng) * r;
                }
            }
        }
        let key = LodKey::containing(level, surface_voxel(source, level, DVec3::from_array(q)));
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// Worst values, mean class mismatch and parent count of one region type.
type Summary = BTreeMap<Region, (Comparison, f64, usize)>;

/// Checks the parents of every region type and of levels 1–10 against the limits.
fn check(source: &CubeHillsSource, seed: u64, strict_top: bool) -> Summary {
    let mut jobs = Vec::new();
    for region in [Region::Interior, Region::Edge, Region::Corner] {
        for level in 1..=10_u8 {
            for key in parents(source, region, level, seed) {
                jobs.push((region, key));
            }
        }
    }
    let results: Vec<(Region, LodKey, Comparison)> = std::thread::scope(|scope| {
        let workers = 6;
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let jobs = &jobs;
                scope.spawn(move || {
                    jobs.iter()
                        .skip(w)
                        .step_by(workers)
                        .map(|&(region, key)| (region, key, compare(source, key)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("a worker panicked"))
            .collect()
    });
    let mut summary = Summary::new();
    let mut violations = Vec::new();
    let mut per_level: BTreeMap<(Region, u8), usize> = BTreeMap::new();
    for (region, key, c) in results {
        let fine = c.ground_offset <= 1
            && c.floor_offset <= 2
            && (!strict_top || c.top_offset <= 1)
            && c.differing <= MAX_DIFFERING
            && c.class_mismatch <= MAX_CLASS_MISMATCH
            && c.quantised <= c.quantised_limit
            && c.quantised_per_column <= 2;
        if !fine {
            violations.push(format!("seed {seed} {region:?} {key:?}: {c:?}"));
        }
        *per_level.entry((region, key.level)).or_default() += 1;
        let entry = summary.entry(region).or_default();
        let worst = &mut entry.0;
        worst.differing = det::max(worst.differing, c.differing);
        worst.class_mismatch = det::max(worst.class_mismatch, c.class_mismatch);
        worst.quantised = det::max(worst.quantised, c.quantised);
        worst.quantised_limit = det::max(worst.quantised_limit, c.quantised_limit);
        worst.quantised_per_column = worst.quantised_per_column.max(c.quantised_per_column);
        worst.raw_differing = det::max(worst.raw_differing, c.raw_differing);
        worst.raw_class_mismatch = det::max(worst.raw_class_mismatch, c.raw_class_mismatch);
        worst.ground_offset = worst.ground_offset.max(c.ground_offset);
        worst.floor_offset = worst.floor_offset.max(c.floor_offset);
        worst.top_offset = worst.top_offset.max(c.top_offset);
        entry.1 += c.class_mismatch;
        entry.2 += 1;
    }
    for (region, (worst, mean, count)) in &mut summary {
        *mean /= *count as f64;
        if *mean > MAX_MEAN_CLASS_MISMATCH {
            violations.push(format!(
                "seed {seed} {region:?}: mean {mean} over {count} parents, worst {worst:?}"
            ));
        }
    }
    // At least 14 distinct parents per region type, level and seed where the cube has that
    // many: it has 8 corners, and on level 10 (the root level) 8 chunks in all.
    for region in [Region::Interior, Region::Edge, Region::Corner] {
        for level in 1..=10_u8 {
            let available = if region == Region::Corner || level == 10 {
                8
            } else {
                PARENTS
            };
            let count = per_level.get(&(region, level)).copied().unwrap_or(0);
            if count < available {
                violations.push(format!(
                    "seed {seed} {region:?} level {level}: {count} parents, {available} needed"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "{} violations:\n{}",
        violations.len(),
        violations.join("\n")
    );
    summary
}

#[test]
// The measured values are reported for the record (they pin nothing).
#[allow(clippy::print_stdout)]
fn cube_coarse_levels_agree_with_downsampled_children() {
    for seed in [HEIMAT_SEED, 42] {
        // With trees and far canopy: the ground within one coarse cell. Without the landmarks,
        // which are structures kept (inflated) on every level, not terrain.
        let summary = check(&cube_hills_forest(seed), seed, false);
        println!("cube hills seed {seed}: {summary:?}");
        // Without trees: the top of the ground and the water within one coarse cell as well.
        let summary = check(&cube_hills_bare(seed), seed, true);
        println!("bare cube hills seed {seed}: {summary:?}");
    }
}

#[test]
fn far_canopy_agrees_with_the_canopy_stand_ins() {
    // Level-4 parents in forests: the outermost vegetation and ground of the far canopy against
    // the level-3 trees downsampled, per owner column, within one coarse cell.
    let source = cube_hills(HEIMAT_SEED);
    let mut rng = Rng::new(77, 1);
    let inner = r() - 2000.0;
    let mut forests = 0;
    for _ in 0..4000 {
        if forests == 14 {
            break;
        }
        let face = Face::ALL[rng.range_u32(0, 6) as usize];
        let (a, b) = (rng.range_f64(-inner, inner), rng.range_f64(-inner, inner));
        let mut q = [0.0; 3];
        q[face.axis()] = if face.is_negative() { -r() } else { r() };
        q[face.u_axis()] = a;
        q[face.v_axis()] = b;
        let key = LodKey::containing(4, surface_voxel(&source, 4, DVec3::from_array(q)));
        let generated = chunk(&source, key);
        let leaves = generated.iter().filter(|&&s| cube_is_leaves(s)).count();
        if leaves < 300 {
            continue;
        }
        forests += 1;
        let down = cube_downsampled(&source, key);
        let vegetation = |s: BlockStateId| cube_class(s) == LodClass::Solid;
        let offset = max_offset(key, &generated, &down, vegetation);
        assert!(offset <= 1, "{key:?}: canopy offset {offset}");
    }
    assert_eq!(forests, 14, "too few forests found");
}
