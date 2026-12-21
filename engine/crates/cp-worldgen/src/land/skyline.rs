//! CPU analogue of the A10 pop probe for L3/L4. Look along +Y at isolated
//! +Z terrain families at the nominal split distance (6 px per parent cell at
//! the front, 60° vertical FOV, 1080p). One family changes at a time. The
//! other vertical layers stay at L4. No neighbour meshes or raster overlap.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::FRAC_PI_3;

use cp_core::det::{max, min, tan};
use cp_core::face::Face;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::BaseSource;

use super::{LandSource, trials};

const WIDTH: usize = 32 * 6;

#[test]
fn half_rows_only_split_steep_areas_and_can_still_merge() {
    let mut heights = [
        0., 8., 0., 8., 8., 0., 16., 0., 8., 8., 8., 8., 8., 8., 8., 8.,
    ];
    assert_eq!(subdivide(&mut heights, 4, |h| h), 1);
    assert_eq!(heights[..8], [8., 8., 0., 8., 8., 8., 16., 0.]);
    // A flat L4 tile on the 64-column grid, then two disjoint risers.
    assert_eq!(rectangles([u64::MAX; 64]), 1);
    let mut rows = [0; 64];
    rows[..12].fill(0b0111);
    rows[12..].fill(0b1100);
    assert_eq!(rectangles(rows), 2);
}

#[test]
fn lateral_motion_of_a_steep_cliff_is_not_its_height() {
    let a = [100., 100., 20., 20.];
    let b = [100., 20., 20., 20.];
    assert_eq!(distance(&a, &b, 1), 0.5);
    assert_eq!(distance(&a, &b, 2), 0.);
    assert_eq!(distance(&[1., 1.], &[4., 4.], 0), 3.);
}

#[test]
fn a_shifted_64_m_wall_has_distinct_row_and_curve_steps() {
    // At 6 px per 16 m cell the wall is 24 px high. The furthest
    // sample centre lies 5.5 px from the shifted riser.
    let wall = |edge| std::array::from_fn::<_, 32, _>(|x| if x < edge { 20. } else { 44. });
    let (a, b) = (wall(10), wall(16));
    let mut samples = Shifts::default();
    for x in 0..a.len() {
        samples.record(&a, &b, x, 1. / 6., (0, 0, 0));
    }
    let [rows, curves] = samples.summary();
    assert_eq!(rows.maximum, 4.);
    assert!((curves.maximum - 5.5 / 6.).abs() < 1e-12);
    assert_eq!(rows.pixel, 10);
}

#[test]
fn a_half_cell_step_projects_to_three_pixels_at_the_front_plane() {
    let focal = 540. / tan(0.5 * FRAC_PI_3);
    let flat = |level: u8, top| {
        let n = 512_usize >> level;
        let heights = vec![top; n * n];
        project(&heights, level, -341., focal)
    };
    let (parent, children) = (flat(4, 11.), flat(3, 3.));
    for (p, c) in parent.iter().zip(children) {
        assert_eq!(c.row - p.row, 3.);
        assert!((3. * p.depth / (16. * focal) - 0.5).abs() < 1e-12);
    }
}

/// The symmetric column distance of cp-app's metrics::skyline_distances.
/// The vertical projection onto the tread in this column gives an upper
/// bound. Every other tread's nearest endpoint is on a riser.
fn distance(a: &[f64], b: &[f64], x: usize) -> f64 {
    let directed = |curve: &[f64], y: f64| {
        let mut best = (curve[x] - y).abs();
        for step in 1..curve.len() {
            let dx = step as f64 - 0.5;
            if dx >= best {
                break;
            }
            for i in [x.wrapping_sub(step), x + step - 1] {
                if i < curve.len() - 1 {
                    let (p, q) = (curve[i], curve[i + 1]);
                    let dy = max(0., max(min(p, q) - y, y - max(p, q)));
                    best = min(best, (dx * dx + dy * dy).sqrt());
                }
            }
        }
        best
    };
    max(directed(a, b[x]), directed(b, a[x]))
}

#[derive(Clone, Copy, PartialEq)]
struct Hit {
    row: f64,
    depth: f64,
}

impl Hit {
    const SKY: Self = Self {
        row: 1080.,
        depth: f64::INFINITY,
    };

    fn first(self, other: Self) -> Self {
        if self.row < other.row || (self.row == other.row && self.depth < other.depth) {
            self
        } else {
            other
        }
    }
}

/// Rasterise a 512 m cube's columns by clipping each pixel column's
/// horizontal ray to each cell, then finding the first pixel-centre ray
/// through that solid interval. Depth is along +Y in metres.
fn project(heights: &[f64], level: u8, floor: f64, focal: f64) -> [Hit; WIDTH] {
    let n = 512_usize >> level;
    let s = f64::from(1u32 << level);
    std::array::from_fn(|px| {
        let slope = (px as f64 + 0.5 - WIDTH as f64 * 0.5) / focal;
        let mut best = Hit::SKY;
        for y in 0..n {
            let d = 16. * focal / 6. + y as f64 * s;
            let a = (256. + d * slope) / s;
            let b = (256. + (d + s) * slope) / s;
            for x in min(a, b).floor() as usize..(max(a, b).ceil() as usize).min(n) {
                let top = min(heights[x + y * n], floor + 512.);
                if top <= floor {
                    continue;
                }
                let left = x as f64 * s - 256.;
                let (u, v) = (left / slope, (left + s) / slope);
                let near = max(d, min(u, v));
                let far = min(d + s, max(u, v));
                let depth = if top >= 0. { near } else { far };
                let row = (539.5 - focal * top / depth).ceil();
                let vertical = (539.5 - row) / focal;
                let enter = max(near, min(floor / vertical, top / vertical));
                let exit = min(far, max(floor / vertical, top / vertical));
                if enter <= exit {
                    best = best.first(Hit { row, depth: enter });
                }
            }
        }
        best
    })
}

#[derive(Clone, Copy)]
struct Sample {
    cells: [f64; 2],
    family: (i64, i64, i64),
    pixel: usize,
}

#[derive(Default)]
struct Shifts(Vec<Sample>);

#[derive(Debug)]
struct Summary {
    p95: f64,
    maximum: f64,
    family: (i64, i64, i64),
    pixel: usize,
}

impl Shifts {
    fn record(&mut self, a: &[f64], b: &[f64], x: usize, scale: f64, family: (i64, i64, i64)) {
        let rows = (a[x] - b[x]).abs();
        let curve = distance(a, b, x);
        assert!(curve <= rows);
        self.0.push(Sample {
            cells: [rows * scale, curve * scale],
            family,
            pixel: x,
        });
    }

    fn summary(&mut self) -> [Summary; 2] {
        std::array::from_fn(|i| {
            self.0.sort_by(|a, b| a.cells[i].total_cmp(&b.cells[i]));
            let maximum = self.0.last().unwrap().cells[i];
            let first = &self.0[self.0.partition_point(|s| s.cells[i] < maximum)];
            Summary {
                p95: self.0[(95 * self.0.len()).div_ceil(100) - 1].cells[i],
                maximum,
                family: first.family,
                pixel: first.pixel,
            }
        })
    }

    #[allow(clippy::print_stdout)]
    fn report(&mut self, label: &str) -> [Summary; 2] {
        let metrics = self.summary();
        for (name, m) in ["vertical", "curve"].iter().zip(&metrics) {
            println!(
                "{label} {} columns, {name}: P95 {:.4}, max {:.4} at {:?}, px {}",
                self.0.len(),
                m.p95,
                m.maximum,
                m.family,
                m.pixel
            );
        }
        metrics
    }
}

/// Mark steep tiles on the original voxel grid once. The sample population
/// must not change when moving the start of coverage between L4 and L3.
fn has_wall(source: &LandSource, x: i64, y: i64) -> bool {
    let w = i64::from(source.def.grid.width);
    let n = 512 / w;
    let mut above = vec![0.; n as usize];
    for j in 0..n {
        let mut left = 0.;
        for (i, old) in above.iter_mut().enumerate() {
            let h = source.drawn_top(0, Face::PosZ, x * 512 + i as i64 * w, y * 512 + j * w);
            if (i > 0 && (h - left).abs() >= 20.) || (j > 0 && (h - *old).abs() >= 20.) {
                return true;
            }
            *old = h;
            left = h;
        }
    }
    false
}

fn tile_keys(source: &LandSource) -> BTreeSet<(i64, i64)> {
    let cube = source.cube();
    let o = i64::from(cube.grid_offset);
    let r = i64::from(cube.edge / 2);
    let mut tiles = BTreeSet::new();
    // Sample one chunk per sixteenth of each face axis, then the central patch.
    for (count, spacing) in [(16, r / 8), (4, 512)] {
        let anchor = |i: i64| (o + (2 * i + 1 - count) * spacing / 2).div_euclid(512);
        for j in 0..count {
            for i in 0..count {
                tiles.insert((anchor(i), anchor(j)));
            }
        }
    }
    tiles
}

fn sample_tiles(source: &LandSource) -> Vec<(i64, i64, bool)> {
    tile_keys(source)
        .into_iter()
        .map(|(x, y)| (x, y, has_wall(source, x, y)))
        .collect()
}

/// One L4 key with L3 coordinates. Leave all four stacks in place on a steep
/// cell, otherwise copy the tallest one, breaking ties in row-major order.
fn subdivide<T: Copy>(cells: &mut [T], width: usize, height: impl Fn(T) -> f64) -> usize {
    let mut splits = 0;
    for j in (0..width).step_by(2) {
        for i in (0..width).step_by(2) {
            let k = j * width + i;
            let indices = [k, k + 1, k + width, k + width + 1];
            let h = indices.map(|k| height(cells[k]));
            let top = h.into_iter().fold(f64::NEG_INFINITY, max);
            if top - h.into_iter().fold(f64::INFINITY, min) > 8. {
                splits += 1;
            } else {
                let winner = cells[indices[h.iter().position(|&y| y == top).unwrap()]];
                for k in indices {
                    cells[k] = winner;
                }
            }
        }
    }
    splits
}

/// Width first, then height, as in cp-mesh's greedy_single. Here one
/// bit represents a half cell on a refined parent.
fn rectangles(mut rows: [u64; 64]) -> usize {
    let mut count = 0;
    for v in 0..64 {
        while rows[v] != 0 {
            let u = rows[v].trailing_zeros();
            let w = (rows[v] >> u).trailing_ones();
            let mask = (u64::MAX >> (64 - w)) << u;
            for row in &mut rows[v..] {
                if *row & mask != mask {
                    break;
                }
                *row &= !mask;
            }
            count += 1;
        }
    }
    count
}

/// Exposed tops and risers in one 512 m square with a one-parent halo.
/// Prices the outer envelope of A10 including crowns and sea, grouping by
/// block state as a material proxy. Excludes underwater and internal faces,
/// skirts and alternate seam meshes. Return counts per nonempty key.
/// A full L3 split uses 256 m keys, local refinement keeps the L4 key.
fn mesh_cost(
    source: &LandSource,
    x: i64,
    y: i64,
    l: u8,
    refine: bool,
) -> BTreeMap<[usize; 3], usize> {
    let n = 512 >> l;
    let pad = n / 32;
    let width = n + 2 * pad;
    let first = source.row(l, Face::PosZ, 0., true) as usize - 1;
    let depth = (source.shape().unwrap().hull.max.z as usize >> l) + 2 - first;
    let start = |k: i64| (k * n as i64 - pad as i64) as i32;
    let region = IAabb::from_min_size(
        IVec3::new(start(x), start(y), first as i32),
        IVec3::new(width as i32, width as i32, depth as i32),
    );
    let mut cells = vec![BlockStateId::AIR; width * width * depth];
    source.fill(l, region, &mut cells, &|| false).unwrap();
    let mut stacks = (0..width * width)
        .map(|p| {
            let base = p % width + p / width * width * depth;
            let z = (0..depth)
                .rfind(|z| !cells[base + z * width].is_air())
                .unwrap();
            (z, base)
        })
        .collect::<Vec<_>>();
    let size = if refine { 64 } else { 32 };
    if refine {
        assert_eq!(l, 3);
        subdivide(&mut stacks, width, |(z, _)| {
            source.altitude(l, Face::PosZ, (first + z + 1) as i64)
        });
    }
    let mut slices = BTreeMap::new();
    for y in 0..n {
        for x in 0..n {
            let k = (y + pad) * width + x + pad;
            let (top, base) = stacks[k];
            let mut add = |face: Face, z: usize| {
                let state = cells[base + z * width];
                let at = [x, y, first + z];
                let pos = at.map(|a| a % size);
                let chunk = at.map(|a| a / size);
                let key = (chunk, face.index(), pos[face.axis()], state);
                let plane = slices.entry(key).or_insert([0_u64; 64]);
                plane[pos[face.v_axis()]] |= 1 << pos[face.u_axis()];
            };
            add(Face::PosZ, top);
            for (face, other) in [
                (Face::NegX, k - 1),
                (Face::PosX, k + 1),
                (Face::NegY, k - width),
                (Face::PosY, k + width),
            ] {
                for z in stacks[other].0 + 1..=top {
                    add(face, z);
                }
            }
        }
    }
    let mut cost = BTreeMap::new();
    for ((key, ..), rows) in slices {
        *cost.entry(key).or_default() += rectangles(rows);
    }
    cost
}

#[test]
#[ignore = "CPU A10 envelope mesh estimate, run in release with --nocapture"]
#[allow(clippy::print_stdout)]
fn wooded_mesh_cost() {
    let src = trials::heimat().cover_from_three();
    let tiles = tile_keys(&src);
    let (mut before, mut after, mut extra, mut dropped) = (0, 0, 0, 0);
    let (mut full, mut parents, mut children) = (0, 0, 0);
    let mut differences = Vec::new();
    for &(x, y) in &tiles {
        let a = mesh_cost(&src, x, y, 4, false);
        let b = mesh_cost(&src, x, y, 3, true);
        let c = mesh_cost(&src, x, y, 3, false);
        let (p, q) = (a.values().sum::<usize>(), b.values().sum::<usize>());
        before += p;
        after += q;
        parents += a.len();
        children += c.len();
        full += c.values().sum::<usize>();
        extra += b.keys().filter(|z| !a.contains_key(*z)).count();
        dropped += a.keys().filter(|z| !b.contains_key(*z)).count();
        differences.push(q as i64 - p as i64);
    }
    differences.sort_unstable();
    println!(
        "A10 {} tiles, exposed greedy quads {before} -> {after}, delta per tile P95 {} max {}, nonempty L4 keys +{extra} -{dropped}",
        tiles.len(),
        differences[(tiles.len() * 95).div_ceil(100) - 1],
        differences.last().unwrap()
    );
    println!("full L3 split: {full} exposed greedy quads, {parents} -> {children} nonempty keys");
    assert!(before > 0 && after > 0 && full > 0);
}

#[allow(clippy::print_stdout)]
fn measure(
    source: &LandSource,
    from: u8,
    refine: bool,
    tiles: &[(i64, i64, bool)],
    trees: bool,
) -> [Summary; 2] {
    let focal = 540. / tan(0.5 * FRAC_PI_3);
    let o = source.frame.offset();
    let r = source.frame.half_edge_i();
    let mut all = Shifts::default();
    let mut walls = Shifts::default();
    let mut families = 0;
    let mut splits = 0;
    let mut total = 0;
    for &(x, y, wall) in tiles {
        let heights = |level: u8| {
            let n = 512_i64 >> level;
            let mut field = (0..n * n)
                .map(|k| source.drawn_top(level, Face::PosZ, x * n + k % n, y * n + k / n))
                .collect::<Vec<_>>();
            if trees {
                let base = field.iter().map(|h| *h as i32).collect::<Vec<_>>();
                if level <= super::trees::LAST_TREE_LEVEL {
                    source.tree_voxels(
                        level,
                        (x * n) as i32,
                        (y * n) as i32,
                        n as i32,
                        &base,
                        |i, h, _| field[i] = max(field[i], f64::from(h)),
                    );
                } else {
                    for j in 0..n {
                        for i in 0..n {
                            let at = (j * n + i) as usize;
                            let u = x * n + i;
                            let v = y * n + j;
                            let near =
                                [(i - 1, j), (i + 1, j), (i, j - 1), (i, j + 1)].map(|(a, b)| {
                                    if (0..n).contains(&a) && (0..n).contains(&b) {
                                        base[(b * n + a) as usize]
                                    } else {
                                        source.drawn_top(level, Face::PosZ, x * n + a, y * n + b)
                                            as i32
                                    }
                                });
                            if let Some((h, _)) = source
                                .tree_voxel_far(level, u as i32, v as i32, base[at], near)
                                .1
                            {
                                field[at] = max(field[at], f64::from(h));
                            }
                        }
                    }
                }
            }
            field
        };
        let (mut p, c) = (heights(4), heights(3));
        // Candidate for a mesh with half-row heights. Keep the highest
        // covered child on a gentle slope. Split the surface only where
        // the relief within one cell exceeds a half row.
        if refine {
            let mut detailed = c.clone();
            splits += subdivide(&mut detailed, 64, |h| h);
            total += 32 * 32;
            p = detailed;
        }
        let layer = |h: f64| ((h + (r + o) as f64) / 512.).floor() as i64;
        let values = p.iter().chain(&c).copied();
        let first = layer(values.clone().fold(f64::INFINITY, min)) - 1;
        let last = layer(values.fold(f64::NEG_INFINITY, max));
        let floor = |z: i64| (512 * z - r - o) as f64;
        let parents: Vec<_> = (first..=last)
            .map(|z| project(&p, if refine { 3 } else { 4 }, floor(z), focal))
            .collect();
        for (i, parent) in parents.iter().enumerate() {
            let z = first + i as i64;
            let children = project(&c, 3, floor(z), focal);
            let others = |px: usize| {
                parents
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != i)
                    .fold(Hit::SKY, |best, (_, layer)| best.first(layer[px]))
            };
            let a = std::array::from_fn::<_, WIDTH, _>(|px| parent[px].first(others(px)));
            let b = std::array::from_fn::<_, WIDTH, _>(|px| children[px].first(others(px)));
            let (rows_a, rows_b) = (a.map(|h| h.row), b.map(|h| h.row));
            let before = all.0.len();
            for px in 0..WIDTH {
                assert!(a[px] != Hit::SKY && b[px] != Hit::SKY);
                let depth = if a[px] == parent[px] {
                    a[px].depth
                } else if b[px] == children[px] {
                    b[px].depth
                } else {
                    continue;
                };
                all.record(&rows_a, &rows_b, px, depth / (16. * focal), (x, y, z));
            }
            families += usize::from(all.0.len() > before);
            if wall {
                walls.0.extend_from_slice(&all.0[before..]);
            }
        }
    }
    assert!(families >= 200);
    println!("cover from L{from}, split {splits}/{total}: {families} families");
    if !walls.0.is_empty() {
        walls.report("tiles with a >=20 m wall");
    }
    all.report("all")
}

#[test]
#[ignore = "CPU skyline probe, run in release with --nocapture"]
#[allow(clippy::print_stdout)]
fn skyline_jump() {
    let mut failures = Vec::new();
    for (name, source) in [("Heimat", trials::heimat()), ("Cinder", trials::cinder())] {
        let tiles = sample_tiles(&source);
        println!(
            "{name}: {} tiles, {} steep",
            tiles.len(),
            tiles.iter().filter(|t| t.2).count()
        );
        let original = source.render_cover();
        let earlier = source.cover_from_three();
        for (label, [vertical, curve]) in [
            ("L4", measure(&original, 4, false, &tiles, false)),
            ("L3", measure(&earlier, 3, false, &tiles, false)),
            ("split L4", measure(&earlier, 3, true, &tiles, false)),
        ] {
            // STREAMING K3 and cp-app/probe/pop.rs use the curve criterion.
            // Also expose the original straight-down step at the same limits.
            for (method, m) in [("vertical", vertical), ("curve", curve)] {
                if m.p95 > 0.5 || m.maximum > 1. {
                    failures.push((name, label, method, m.p95, m.maximum));
                }
            }
        }
    }
    assert!(failures.is_empty(), "P95 > 0.5 or max > 1: {failures:?}");
}

#[test]
#[ignore = "A10 with tree voxels on final Heimat, L3 cover"]
fn wooded_skyline() {
    let src = trials::heimat().cover_from_three();
    let tiles = sample_tiles(&src);
    let plain = measure(&src, 3, false, &tiles, true);
    let split = measure(&src, 3, true, &tiles, true);
    assert!(
        plain
            .into_iter()
            .chain(split)
            .all(|m| m.p95 <= 0.5 && m.maximum <= 1.)
    );
}
