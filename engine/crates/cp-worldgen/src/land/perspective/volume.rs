//! Portraits across cube faces need the actual three-dimensional fill.
//! Traverse chunks selected at the nominal 1080p split distances, skipping
//! empty chunks. Both sea and rock use the shared moved vertex planes.

use super::{Hit, LandSource, PaletteRole, V, clamp, max, min, parallel_fill};
use cp_core::{
    coords::{CHUNK_VOLUME, LodKey},
    ids::BlockStateId,
    math::{IAabb, IVec3},
};
use cp_voxel::BaseSource;

pub(super) struct Volume {
    level: u8,
    offset: V,
    nodes: Vec<Node>,
    pages: Vec<Page>,
}

#[derive(Clone, Copy)]
enum Node {
    Branch(usize),
    Leaf(usize),
}

struct Page {
    planes: [[f64; 33]; 3],
    cells: Vec<u8>,
}

impl Page {
    fn new(source: &LandSource, key: LodKey) -> Self {
        let start = key.pos * 32;
        let planes = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                if j == 0 || j == 32 {
                    // Enter and leave by the same nominal chunk boxes used by
                    // the octree. Heimat's datum always lies inside a chunk.
                    return f64::from((start[i] + j as i32) * key.cell_size());
                }
                source.plane(key.level, i64::from(start[i]) + j as i64)
                    + source.frame.offset() as f64
            })
        });
        let cells = if source.subtree_empty(key) {
            Vec::new()
        } else {
            let b = IAabb::from_min_size(start, IVec3::splat(32));
            let mut cells = vec![BlockStateId::AIR; CHUNK_VOLUME];
            source.fill(key.level, b, &mut cells, &|| false).unwrap();
            if cells.iter().all(|id| id.is_air()) {
                Vec::new()
            } else {
                // trials::heimat uses the numbered palette in role order.
                cells.into_iter().map(|id| id.0 as u8).collect()
            }
        };
        Self { planes, cells }
    }
}

fn split(eye: V, key: LodKey) -> bool {
    let b = key.aabb_voxels();
    let closest = V::from_array(std::array::from_fn(|i| {
        clamp(eye[i], f64::from(b.min[i]), f64::from(b.max[i]))
    }));
    // A six-pixel parent at 60 degrees vertical on a 1080-row frame.
    key.level > 0 && (eye - closest).length() < 90. * 3f64.sqrt() * f64::from(key.cell_size())
}

fn choose(eye: V, nodes: &mut Vec<Node>, keys: &mut Vec<LodKey>, index: usize, key: LodKey) {
    if split(eye, key) {
        let first = nodes.len();
        nodes[index] = Node::Branch(first);
        nodes.resize(first + 8, Node::Leaf(0));
        for (i, child) in key.children().into_iter().enumerate() {
            choose(eye, nodes, keys, first + i, child);
        }
    } else {
        nodes[index] = Node::Leaf(keys.len());
        keys.push(key);
    }
}

fn first_axis(next: V) -> usize {
    if next.x <= next.y && next.x <= next.z {
        0
    } else if next.y <= next.z {
        1
    } else {
        2
    }
}

impl Volume {
    pub(super) fn new(source: &LandSource, eye: V) -> Self {
        let offset = V::splat(source.frame.offset() as f64);
        let level = source.cube().root_level();
        let mut nodes = vec![Node::Leaf(0); 8];
        let mut keys = Vec::new();
        for i in 0..8 {
            let key = LodKey::new(level, -LodKey::octant_offset(i));
            choose(eye + offset, &mut nodes, &mut keys, i, key);
        }
        let mut pages = Vec::new();
        pages.resize_with(keys.len(), || Page {
            planes: [[0.; 33]; 3],
            cells: Vec::new(),
        });
        parallel_fill(&mut pages, |i| Page::new(source, keys[i]));
        Self {
            level,
            offset,
            nodes,
            pages,
        }
    }

    fn page(&self, p: V) -> &Page {
        let mut level = self.level;
        let voxel = p.floor().as_ivec3();
        let mut index = LodKey::containing(level, voxel).octant();
        loop {
            match self.nodes[index] {
                Node::Leaf(i) => return &self.pages[i],
                Node::Branch(first) => {
                    level -= 1;
                    index = first + LodKey::containing(level, voxel).octant();
                }
            }
        }
    }

    /// The ray and the returned hit are in the rotating body frame in metres.
    pub(super) fn trace(&self, eye: V, dir: V) -> Option<Hit> {
        let o = eye + self.offset;
        let extent = f64::from(32 << self.level);
        let mut t = 0.;
        let mut far = f64::INFINITY;
        let mut normal = V::Z;
        let cross = |i: usize, p: f64| {
            if dir[i] == 0. {
                f64::INFINITY
            } else {
                (p - o[i]) / dir[i]
            }
        };
        let step = dir.signum();
        for i in 0..3 {
            if dir[i] == 0. {
                if o[i].abs() >= extent {
                    return None;
                }
                continue;
            }
            t = max(t, cross(i, -step[i] * extent));
            far = min(far, cross(i, step[i] * extent));
        }
        while t + 1e-6 < far {
            // The nominal lattice finds the page. A binary search among the
            // drawn planes then locates its first cell even at a sea joint.
            let p = o + dir * (t + 1e-6);
            let page = self.page(p);
            let edges = &page.planes;
            let mut cell = [0; 3];
            let mut next = V::ZERO;
            for i in 0..3 {
                if page.cells.is_empty() {
                    next[i] = cross(i, edges[i][if dir[i] > 0. { 32 } else { 0 }]);
                } else {
                    cell[i] = edges[i][1..32].partition_point(|&v| v <= p[i]);
                    next[i] = cross(i, edges[i][cell[i] + usize::from(dir[i] > 0.)]);
                }
            }
            loop {
                if !page.cells.is_empty() {
                    let [x, y, z] = cell;
                    let id = page.cells[x + 32 * (z + 32 * y)];
                    if id > 0 {
                        return Some(Hit {
                            p: eye + dir * t,
                            normal,
                            distance: t,
                            role: PaletteRole::ALL[usize::from(id - 1)],
                            size: (edges[0][32] - edges[0][0]) / 32.,
                        });
                    }
                }
                let i = first_axis(next);
                t = next[i];
                normal = V::AXES[i] * -step[i];
                if page.cells.is_empty() {
                    break;
                }
                cell[i] = cell[i].wrapping_add_signed(step[i] as isize);
                if cell[i] >= 32 {
                    break;
                }
                next[i] = cross(i, edges[i][cell[i] + usize::from(dir[i] > 0.)]);
            }
        }
        None
    }
}

#[test]
fn axial_views_stop_at_the_joint_and_detect_water() {
    use crate::land::{LandDef, Rim, trials};
    let mut def = LandDef {
        rim: Rim::Sea,
        ..LandDef::default()
    };
    def.macro_form.hills = 0.;
    def.macro_form.mountains = 0.;
    def.macro_form.datum = -120.;
    let sea = trials::build(1, trials::HOME, def).cover_from_three();
    let eye = V::Z * 120000.;
    let planet = Volume::new(&sea, eye);
    for away in V::AXES.into_iter().flat_map(|axis| [axis, -axis]) {
        let hit = planet.trace(away * eye.z, -away).unwrap();
        assert_eq!(hit.p, away * sea.frame.half_edge());
        assert_eq!(hit.role, PaletteRole::Water);
    }
    assert!(planet.trace(eye, V::X).is_none());
}
