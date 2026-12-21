//! Structural wood. Every terminal cell carries its own canopy.

use super::Node;
use cp_core::{
    face::Face,
    hash::{Rng, hash_str},
    math::{DVec3, IVec3},
};
use std::collections::BTreeMap;

/// Trace the segment in lattice coordinates. At a shared edge or corner process
/// one crossing at a time in axis order so consecutive logs always share a face.
fn trace(start: DVec3, end: DVec3, mut visit: impl FnMut(IVec3)) {
    let offset = DVec3::new(0.5, 0.0, 0.5);
    let mut cell = (start + offset).floor().as_ivec3();
    let last = (end + offset).floor().as_ivec3();
    let step = (last - cell).signum();
    while cell != last {
        let crossing = |axis: usize| {
            let plane = cell[axis] + i32::from(step[axis] > 0);
            (f64::from(plane) - offset[axis] - start[axis]) / (end[axis] - start[axis])
        };
        let axis = (0..3)
            .filter(|&a| cell[a] != last[a])
            .min_by(|&a, &b| crossing(a).total_cmp(&crossing(b)))
            .expect("one or more crossings remain");
        cell[axis] += step[axis];
        visit(cell);
    }
}

/// Include the cells between scaffold joints when the buds look for room.
pub(super) fn occupied(nodes: &[Node]) -> Vec<IVec3> {
    let mut cells = vec![IVec3::ZERO];
    for node in nodes.iter().skip(1) {
        trace(nodes[node.parent].pos, node.pos, |p| cells.push(p));
    }
    cells
}

/// Unique metre cells with one supporting block per endpoint. Sapwood area
/// adds below the first fork, above which each arm occupies a single cell.
pub(super) fn raster(nodes: &[Node], diameter: u32, leader: usize) -> (Vec<IVec3>, Vec<usize>) {
    let mut blocks = Vec::new();
    let mut indices = BTreeMap::new();
    let mut insert = |cell: IVec3| {
        *indices.entry(cell.to_array()).or_insert_with(|| {
            blocks.push(cell);
            blocks.len() - 1
        })
    };
    let mut stamp = |cell: IVec3, width: i32| {
        let centre = insert(cell);
        let offsets = (1 - width) / 2..=width / 2;
        for u in offsets.clone() {
            for v in offsets.clone() {
                if u != 0 || v != 0 {
                    insert(cell + IVec3::new(u, 0, v));
                }
            }
        }
        centre
    };
    let mut supports = Vec::with_capacity(nodes.len());
    supports.push(stamp(IVec3::ZERO, diameter as i32));
    for (i, node) in nodes.iter().enumerate().skip(1) {
        let mut support = supports[node.parent];
        let width = if i <= leader {
            let share = f64::from(node.pipes) / f64::from(nodes[0].pipes);
            ((f64::from(diameter) * share.sqrt()).round() as i32).max(1)
        } else {
            1
        };
        trace(nodes[node.parent].pos, node.pos, |cell| {
            support = stamp(cell, width)
        });
        supports.push(support);
    }
    (blocks, supports)
}

/// Thicken only the common bole. Appending cells preserves the support
/// indices of the metre-wide arms above the first fork.
pub(super) fn buttress(blocks: &mut Vec<IVec3>, fork: usize, seed: u64) {
    let mut rng = Rng::new(seed, hash_str("tree.roots"));
    let sign = |r: &mut Rng| if r.range_u32(0, 2) == 0 { 1 } else { -1 };
    let x = IVec3::X * sign(&mut rng);
    let z = IVec3::Z * sign(&mut rng);
    for (offset, short) in [(x, 0), (z, 1), (x + z, 2)] {
        for y in 0..fork.saturating_sub(short).max(3) {
            blocks.push(offset + IVec3::Y * y as i32);
        }
    }
    let roots = [(x, x), (z, z), (IVec3::ZERO, -x), (IVec3::ZERO, -z)];
    let long = rng.range_u32(0, 4) as usize;
    for (i, (base, dir)) in roots.into_iter().enumerate() {
        blocks.push(base + dir);
        if i == long {
            blocks.push(base + 2 * dir);
        }
    }
}

/// Reachability from surviving foot cells, in template block order. A cut
/// through one side of a thick trunk can leave another route to a branch.
pub(super) fn connected(blocks: &[IVec3], present: impl Fn(IVec3) -> bool) -> Vec<bool> {
    let mut live = vec![false; blocks.len()];
    let mut frontier = Vec::new();
    let mut remaining = BTreeMap::new();
    for (i, &cell) in blocks.iter().enumerate() {
        if present(cell) {
            if cell.y == 0 {
                live[i] = true;
                frontier.push(cell);
            } else {
                remaining.insert(cell.to_array(), i);
            }
        }
    }
    while let Some(cell) = frontier.pop() {
        for face in Face::ALL {
            let neighbour = cell + face.normal();
            if let Some(i) = remaining.remove(&neighbour.to_array()) {
                live[i] = true;
                frontier.push(neighbour);
            }
        }
    }
    live
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(cell: IVec3, parent: usize, pipes: u32) -> Node {
        Node {
            pos: cell.as_dvec3() + 0.5 * DVec3::Y,
            parent,
            pipes,
        }
    }

    #[test]
    fn tied_crossings_leave_a_face_connected_path_even_on_negative_axes() {
        let tip = IVec3::new(3, 5, -3);
        let nodes = [
            node(IVec3::ZERO, 0, 1),
            node(IVec3::Y * 2, 0, 1),
            node(tip, 1, 1),
        ];
        let (blocks, supports) = raster(&nodes, 1, 1);
        assert_eq!(occupied(&nodes), blocks);
        assert_eq!(blocks.len(), 12);
        assert_eq!(blocks[supports[2]], tip);
        for pair in blocks.windows(2) {
            assert_eq!((pair[0] - pair[1]).length_squared(), 1);
        }
        // The two sides of the break can still touch along an edge.
        let cut = blocks[6];
        let live = connected(&blocks, |cell| cell != cut);
        assert!(live[..6].iter().all(|&b| b));
        assert!(live[6..].iter().all(|&b| !b));
    }

    #[test]
    fn a_thick_trunk_can_survive_a_partial_cut_but_a_severed_limb_loses_its_tips() {
        let fork = IVec3::Y * 2;
        let end = fork + IVec3::X * 5;
        let nodes = [
            node(IVec3::ZERO, 0, 10),
            node(fork, 0, 10),
            node(end, 1, 2),
            node(fork + IVec3::Y * 2, 1, 8),
            node(end + IVec3::Z, 2, 1),
            node(end - IVec3::Z, 2, 1),
            node(end + IVec3::Z + IVec3::Y, 4, 1),
        ];
        for diameter in [2, 3] {
            let (blocks, supports) = raster(&nodes, diameter, 1);
            assert_eq!(blocks[0], IVec3::ZERO);
            let foot = blocks.iter().filter(|p| p.y == 0).count();
            assert_eq!(foot, (diameter * diameter) as usize);
            for i in 4..7 {
                assert_eq!(
                    blocks[supports[i]].as_dvec3() + 0.5 * DVec3::Y,
                    nodes[i].pos
                );
                let from = blocks[supports[nodes[i].parent]];
                assert_eq!((blocks[supports[i]] - from).length_squared(), 1);
            }
            let intact = connected(&blocks, |p| p != IVec3::Y);
            assert!(intact[supports[2]]);
            let pruned = connected(&blocks, |p| p != fork + IVec3::X * 3);
            assert!(!pruned[supports[2]]);
            assert!(pruned[supports[3]]);
            assert!(supports[4..].iter().all(|&s| !pruned[s]));
            let felled = connected(&blocks, |p| p.y > 0);
            assert!(!felled.contains(&true));
        }
    }
}
