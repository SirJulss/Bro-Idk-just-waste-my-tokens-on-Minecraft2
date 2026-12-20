//! Seams of the cube hills (STREAMING.md §4.3, §4.9): the faces of an edge or a corner evaluate
//! the same surface bit for bit; the ground is watertight across edges and corners on every
//! level (no air pocket enclosed by ground or water); no water lies in the wedge beyond an edge.

use std::collections::VecDeque;

use cp_core::coords::MAX_LOD_LEVEL;
use cp_core::face::Face;
use cp_core::hash::Rng;
use cp_core::ids::BlockStateId;
use cp_core::math::{IAabb, IVec3};
use cp_voxel::{BaseSource, region_index, region_volume};
use cp_worldgen::CubeHillsSource;

use crate::common::{HEIMAT, HEIMAT_SEED, cube_hills, cube_hills_bare, cube_key};

fn r() -> f64 {
    f64::from(HEIMAT.edge / 2)
}

fn o() -> i32 {
    HEIMAT.grid_offset
}

/// The chart coordinates `(a, b)` of `face` of the body point `q`.
fn chart(face: Face, q: [f64; 3]) -> (f64, f64) {
    (q[face.u_axis()], q[face.v_axis()])
}

/// The twelve edges as pairs of faces with different axes.
fn edges() -> Vec<(Face, Face)> {
    let mut edges = Vec::new();
    for a in Face::ALL {
        for b in Face::ALL {
            if a.axis() < b.axis() {
                edges.push((a, b));
            }
        }
    }
    edges
}

/// A body point beyond the edge `(a, b)`: both normal coordinates at or beyond `R`, the third
/// anywhere along the edge.
fn beyond_edge(rng: &mut Rng, (a, b): (Face, Face), along: f64) -> [f64; 3] {
    let mut q = [0.0; 3];
    let out = |face: Face, rng: &mut Rng| {
        let s = if face.is_negative() { -1.0 } else { 1.0 };
        s * (r() + rng.range_f64(0.0, 900.0))
    };
    q[a.axis()] = out(a, rng);
    q[b.axis()] = out(b, rng);
    q[3 - a.axis() - b.axis()] = along;
    q
}

#[test]
fn kiesel_has_dark_ground_right_up_to_closed_edges() {
    let source = crate::common::kiesel_impacts(true);
    let mare = source.palettes().faces[0].water;
    let mut dark = 0;
    for (a, b) in edges() {
        let normal = a.normal() + b.normal();
        let mut along = IVec3::ZERO;
        along[3 - a.axis() - b.axis()] = 1;
        let outward = normal.to_array().map(|v| (v != 0).then_some(v > 0));
        for i in -3..=3 {
            let q = normal * 2750 + along * (i * 760);
            for level in 0..=7 {
                let heights = [a, b].map(|face| {
                    let (u, v) = chart(face, q.as_dvec3().to_array());
                    source.surface_height_at(level, face, u, v)
                });
                assert_eq!(heights[0].to_bits(), heights[1].to_bits());
                let centre = q >> u32::from(level);
                let half = IVec3::splat(7);
                let region = IAabb::new(centre - half, centre + half);
                let cells = fill(&source, level, region);
                assert_eq!(enclosed_air(&cells, region, outward), 0);
                if level == 0 {
                    let inside = q - normal.max(IVec3::ZERO);
                    let state = cells[region_index(region, inside)];
                    assert!(!state.is_air());
                    dark += usize::from(state == mare);
                }
            }
        }
    }
    assert!(dark > 10, "only {dark} of 84 edge samples are mare");
}

#[test]
fn kiesel_corner_heights_and_intervals_agree_on_every_level() {
    let source = crate::common::kiesel_impacts(true);
    for level in 0..=7 {
        let (low, high) = source.height_bounds(level);
        assert!(low >= -128.0);
        for corner in 0..8 {
            let q: [f64; 3] = core::array::from_fn(|i| {
                if corner & (1 << i) == 0 {
                    2750.0
                } else {
                    -2750.0
                }
            });
            let heights = [0, 1, 2].map(|i| {
                let face = Face::from_axis(i, q[i] < 0.0);
                let (a, b) = chart(face, q);
                let h = source.surface_height_at(level, face, a, b);
                let (lo, hi) = source.height_interval(level, face, [a; 2], [b; 2]);
                assert!(lo <= h && h <= hi && low <= h && h <= high);
                assert!(hi - lo < 0.00001);
                h.to_bits()
            });
            assert_eq!(heights, [heights[0]; 3]);
            let centre = IVec3::from_array(q.map(|c| c as i32)) >> u32::from(level);
            let half = IVec3::splat(8);
            let region = IAabb::new(centre - half, centre + half);
            let outward = q.map(|c| Some(c > 0.0));
            let cells = fill(&source, level, region);
            assert_eq!(enclosed_air(&cells, region, outward), 0);
        }
    }
}

#[test]
fn kiesel_slices_match_the_whole_column_grid_on_both_sides_of_an_edge() {
    let source = crate::common::kiesel_impacts(true);
    let cover = source.render_cover();
    for level in 0..=7 {
        let centre = IVec3::new(2750, -2750, 470) >> u32::from(level);
        let half = IVec3::splat(11);
        let region = IAabb::new(centre - half, centre + half);
        let whole = fill(&cover, level, region);
        for z in [centre.z - 1, centre.z + 1] {
            let mut slice = region;
            slice.min.z = z;
            slice.max.z = z + 1;
            let part = fill(&cover, level, slice);
            for x in slice.min.x..slice.max.x {
                for y in slice.min.y..slice.max.y {
                    let cell = IVec3::new(x, y, z);
                    assert_eq!(
                        whole[region_index(region, cell)],
                        part[region_index(slice, cell)]
                    );
                }
            }
        }
    }
}

#[test]
fn surfaces_are_bit_equal_from_both_owners_of_an_edge() {
    let source = cube_hills(HEIMAT_SEED);
    let edges = edges();
    assert_eq!(edges.len(), 12);
    let mut rng = Rng::new(41, 1);
    for i in 0..10_000 {
        let edge = edges[i % 12];
        let along = rng.range_f64(-r(), r());
        let q = beyond_edge(&mut rng, edge, along);
        for level in 0..=MAX_LOD_LEVEL {
            let (a0, b0) = chart(edge.0, q);
            let (a1, b1) = chart(edge.1, q);
            let h0 = source.surface_height_at(level, edge.0, a0, b0);
            let h1 = source.surface_height_at(level, edge.1, a1, b1);
            assert_eq!(h0.to_bits(), h1.to_bits(), "{edge:?} {q:?} level {level}");
        }
    }
    // The 8 corners from all three faces.
    for corner in 0..8 {
        let sign = |bit: usize| if corner & bit == 0 { 1.0 } else { -1.0 };
        let q = [
            sign(1) * (r() + 40.0),
            sign(2) * (r() + 3.0),
            sign(4) * (r() + 700.0),
        ];
        let faces = [0, 1, 2].map(|axis| Face::from_axis(axis, q[axis] < 0.0));
        for level in 0..=MAX_LOD_LEVEL {
            let heights = faces.map(|face| {
                let (a, b) = chart(face, q);
                source.surface_height_at(level, face, a, b).to_bits()
            });
            assert!(
                heights.iter().all(|&h| h == heights[0]),
                "corner {corner} level {level}"
            );
        }
    }
}

/// The lattice cell of `level` at the crest of an edge or corner: the body point `q` with every
/// coordinate at `±R` pushed out to `±(R + H')`.
fn crest_cell(source: &CubeHillsSource, level: u8, q: [f64; 3]) -> IVec3 {
    let face = Face::from_dominant_axis(cp_core::math::DVec3::from_array(q));
    let (a, b) = chart(face, q);
    let height = source.surface_height_at(level, face, a, b);
    let lift = |c: f64| {
        if c.abs() >= r() {
            c.signum() * (r() + height)
        } else {
            c
        }
    };
    let size = f64::from(1_u32 << level);
    IVec3::new(
        ((lift(q[0]) + f64::from(o())) / size).floor() as i32,
        ((lift(q[1]) + f64::from(o())) / size).floor() as i32,
        ((lift(q[2]) + f64::from(o())) / size).floor() as i32,
    )
}

/// The cells of `region` (cells of `level`) that are air and not connected to the outward faces
/// of the box through air (6-neighbourhood); `outward` names, per axis, the side of the box that
/// faces away from the cube (`Some(true)` = max side, `Some(false)` = min side).
fn enclosed_air(cells: &[BlockStateId], region: IAabb, outward: [Option<bool>; 3]) -> usize {
    let mut reached = vec![false; cells.len()];
    let mut queue = VecDeque::new();
    let air = |index: usize| cells[index].is_air();
    for y in region.min.y..region.max.y {
        for z in region.min.z..region.max.z {
            for x in region.min.x..region.max.x {
                let cell = IVec3::new(x, y, z);
                let on_outward = (0..3).any(|axis| match outward[axis] {
                    Some(true) => cell[axis] == region.max[axis] - 1,
                    Some(false) => cell[axis] == region.min[axis],
                    None => false,
                });
                let index = region_index(region, cell);
                if on_outward && air(index) && !reached[index] {
                    reached[index] = true;
                    queue.push_back(cell);
                }
            }
        }
    }
    while let Some(cell) = queue.pop_front() {
        for step in [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ] {
            let next = cell + step;
            if !region.contains(next) {
                continue;
            }
            let index = region_index(region, next);
            if air(index) && !reached[index] {
                reached[index] = true;
                queue.push_back(next);
            }
        }
    }
    cells
        .iter()
        .zip(&reached)
        .filter(|&(state, &reached)| state.is_air() && !reached)
        .count()
}

fn fill(source: &dyn BaseSource, level: u8, region: IAabb) -> Vec<BlockStateId> {
    let mut cells = vec![BlockStateId::UNCHANGED; region_volume(region)];
    source
        .fill(level, region, &mut cells, &|| false)
        .expect("never cancelled");
    cells
}

#[test]
fn edges_and_corners_enclose_no_air() {
    // 24 boxes, 40 cells wide around the crest, on levels 0–6: the 12 edges, 4 of them at a
    // second place, and the 8 corners. The bare terrain: overlapping tree crowns may roof air in
    // on purpose, which is no seam.
    let source = cube_hills_bare(HEIMAT_SEED);
    let mut rng = Rng::new(43, 1);
    let mut places: Vec<[f64; 3]> = Vec::new();
    for (i, &(a, b)) in edges()
        .iter()
        .enumerate()
        .chain(edges().iter().enumerate().take(4))
    {
        let mut q = [0.0; 3];
        q[a.axis()] = if a.is_negative() { -r() } else { r() };
        q[b.axis()] = if b.is_negative() { -r() } else { r() };
        q[3 - a.axis() - b.axis()] = rng.range_f64(-0.8 * r(), 0.8 * r()) + i as f64;
        places.push(q);
    }
    for corner in 0..8 {
        let sign = |bit: usize| if corner & bit == 0 { r() } else { -r() };
        places.push([sign(1), sign(2), sign(4)]);
    }
    assert_eq!(places.len(), 24);
    let mut solid_and_air = 0;
    for q in &places {
        let outward: [Option<bool>; 3] =
            core::array::from_fn(|axis| (q[axis].abs() >= r()).then_some(q[axis] > 0.0));
        for level in 0..=6_u8 {
            let centre = crest_cell(&source, level, *q);
            let region = IAabb::new(centre - IVec3::splat(20), centre + IVec3::splat(20));
            let cells = fill(&source, level, region);
            let enclosed = enclosed_air(&cells, region, outward);
            assert_eq!(
                enclosed, 0,
                "{q:?} level {level}: {enclosed} enclosed air cells"
            );
            let air = cells.iter().filter(|s| s.is_air()).count();
            if air > 100 && air < cells.len() - 100 {
                solid_and_air += 1;
            }
        }
    }
    // The boxes really straddle the surface.
    assert!(
        solid_and_air > 120,
        "{solid_and_air} of 168 boxes hold ground and air"
    );
}

#[test]
fn no_water_lies_beyond_an_edge() {
    let source = cube_hills(HEIMAT_SEED);
    let mut rng = Rng::new(44, 1);
    let mut checked = 0;
    for (i, &edge) in edges().iter().enumerate() {
        for level in [0_u8, 1, 2, 4, 6] {
            let along = rng.range_f64(-0.9 * r(), 0.9 * r()) + i as f64;
            // A box in the wedge: both normal coordinates beyond R (lattice R + o and further).
            let size = 1_i32 << level;
            let mut min = [0_i32; 3];
            let mut max = [0_i32; 3];
            for face in [edge.0, edge.1] {
                let axis = face.axis();
                let r = HEIMAT.edge as i32 / 2;
                if face.is_negative() {
                    // Body q < −R: lattice < o − R.
                    max[axis] = (o() - r).div_euclid(size);
                    min[axis] = max[axis] - 24;
                } else {
                    min[axis] = (o() + r).div_euclid(size) + 1;
                    max[axis] = min[axis] + 24;
                }
            }
            let third = 3 - edge.0.axis() - edge.1.axis();
            min[third] = ((along + f64::from(o())) / f64::from(size)).floor() as i32;
            max[third] = min[third] + 24;
            let region = IAabb::new(IVec3::from_array(min), IVec3::from_array(max));
            let cells = fill(&source, level, region);
            let water = cells
                .iter()
                .filter(|&&s| cube_key(s) == "test:water")
                .count();
            assert_eq!(water, 0, "{edge:?} level {level}: water beyond the edge");
            checked += cells.len();
        }
    }
    assert!(checked > 100_000);
}
