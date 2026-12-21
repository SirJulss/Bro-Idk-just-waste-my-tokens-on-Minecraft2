//! One indexed surface per distinct template. Only the sparse set of
//! pruned trees needs another atlas. The light volume shares the field.
use super::*;
use cp_worldgen::growth::Pose;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

const CARD_BUDGET: usize = 65_536 / 5;
const EMPTY: TreeMesh<'static> = TreeMesh {
    vertices: &[[0.; 8]],
    indices: &[0, 0, 0],
    coarse_indices: &[],
};

#[derive(Default)]
pub(super) struct Atlas {
    vertices: Vec<[f32; 8]>,
    indices: Vec<u32>,
}

fn draw(shape: &Shape, first: u32, edited: bool) -> TreeDraw {
    let end = first + shape.full.len() as u32;
    TreeDraw {
        edited,
        full: first..end,
        coarse: end..end + shape.coarse.len() as u32,
        copies: [0; 3],
    }
}

impl Atlas {
    fn append(&mut self, shape: &Shape) -> TreeDraw {
        let d = draw(shape, self.indices.len() as u32, true);
        let offset = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&shape.vertices);
        self.indices
            .extend(shape.full.iter().chain(&shape.coarse).map(|&i| i + offset));
        d
    }

    pub fn from_shapes(shapes: &[Shape]) -> Self {
        let mut a = Self::default();
        for shape in shapes {
            a.append(shape);
        }
        a
    }

    pub fn mesh(&self) -> TreeMesh<'_> {
        if self.indices.is_empty() {
            return EMPTY;
        }
        TreeMesh {
            vertices: &self.vertices,
            indices: &self.indices,
            coarse_indices: &[],
        }
    }
}

pub(super) struct Placement<'a> {
    pub tree: Tree<'a>,
    pub id: usize,
    pub edit: Option<&'a Shape>,
    pub root: IVec3,
    pub face: Option<Face>,
    pub eye: Vec3,
    pub target: Option<Vec3>,
    pub visible: bool,
}

pub(super) fn capture<'a>(
    trees: &[Tree<'a>],
    origin: IVec3,
    eye: Vec3,
) -> (Vec<Shape>, Vec<Placement<'a>>) {
    let mut ids = BTreeMap::new();
    let mut book = Vec::new();
    let mut sites = Vec::new();
    for &tree in trees {
        if tree.tree.lumps.is_empty() {
            continue;
        }
        let key = tree.tree.lumps.iter().map(|l| l.seed).collect::<Vec<_>>();
        let id = *ids.entry(key).or_insert_with(|| {
            let id = book.len();
            book.push(Shape::grow(tree.species.leaf as usize, tree.tree));
            id
        });
        sites.push(Placement {
            tree,
            id,
            edit: None,
            root: origin,
            face: None,
            eye,
            target: None,
            visible: true,
        });
    }
    (book, sites)
}

/// The painted leaf clusters of one species: atlas brush, the share of
/// crown vertices that carry a card, and the card's width, height and
/// extra length where it hangs below the crown. The brush also selects the
/// species' leaf light in the crown shader (`leaf_light` in `trees.wgsl`).
struct Look {
    brush: f32,
    density: f32,
    size: [f32; 2],
    hang: f32,
}

impl Look {
    fn of(leaf: Leaf) -> Self {
        let (brush, density, size, hang) = match leaf {
            Leaf::Diamond => (0., 1., [2.24, 2.04], 0.72),
            Leaf::Lobed => (1., 0.80, [2.50, 2.30], 0.40),
            Leaf::Needle => (2., 0.85, [1.90, 2.60], 0.90),
            Leaf::Petal => (3., 0.82, [2.30, 2.20], 0.30),
            Leaf::Oval => (4., 0.78, [1.70, 1.60], 0.30),
        };
        Self {
            brush,
            density,
            size,
            hang,
        }
    }
}

#[derive(Default)]
pub(super) struct Batch {
    pub records: Vec<TreeInstance>,
    pub counts: [u32; 2],
    pub bytes: u64,
    pub rim: u32,
    draws: Vec<TreeDraw>,
    edits: Atlas,
}

fn pose(turn: Pose, p: Vec3) -> Vec3 {
    turn.point(p.as_dvec3()).as_vec3()
}

// The worker bins the eye in four-metre cells. Leave four metres of
// overlap past the end of both shader fades, even across a diagonal.
fn group(visible: bool, d: f32) -> usize {
    if !visible {
        2
    } else if d >= 120. {
        1
    } else {
        0
    }
}

impl Batch {
    #[cfg(test)]
    pub fn work(&self) -> [usize; 2] {
        let mut total = [self.rim as usize * 2, 0];
        for d in &self.draws {
            let [a, b, c] = d.copies.map(|i| i as usize);
            total[0] += (a * d.full.len() + b * d.coarse.len()) / 3;
            total[1] += (a + b + c) * d.coarse.len() / 3;
        }
        total
    }
    pub fn view(&self) -> TreeBatch<'_> {
        TreeBatch {
            records: &self.records,
            counts: [self.counts[0], self.counts[1], self.rim],
            draws: &self.draws,
            edits: (!self.edits.indices.is_empty()).then(|| self.edits.mesh()),
        }
    }

    pub fn pack(
        book: &[Shape],
        sites: Vec<Placement<'_>>,
        fade: impl Fn(&Placement<'_>, IVec3) -> cp_stream::FadeCmd,
    ) -> Result<Self, Failure> {
        let mut result = Self::default();
        let mut index = 0;
        let mut base_bytes = 0;
        for shape in book {
            let d = draw(shape, index, false);
            index = d.coarse.end;
            base_bytes += shape.vertices.len() as u64 * 32;
            result.draws.push(d);
        }
        base_bytes += u64::from(index) * 4;
        let mut queue = Vec::new();
        for s in sites {
            let shape = s.edit.unwrap_or(&book[s.id]);
            if shape.full.is_empty() {
                continue;
            }
            let id = if s.edit.is_some() {
                result.draws.push(result.edits.append(shape));
                result.draws.len() - 1
            } else {
                s.id
            };
            let t = s.tree;
            let c = shape.field.iter().map(|b| b.c).sum::<Vec3>() / shape.field.len() as f32;
            let centre = t.root + pose(t.pose, c);
            let d = centre.distance(s.eye);
            let spruce = usize::from(matches!(t.species.leaf, Leaf::Needle));
            let slot = group(s.visible, d);
            result.draws[id].copies[slot] += 1;
            queue.push(((spruce, id, slot), s, shape, centre, d));
        }
        queue.sort_by_key(|x| x.0);
        result.draws.retain(|d| d.copies != [0; 3]);
        // The clipmap prefix is in species order. Keep pose records in atlas
        // order even when the template table interleaves spruce and oak.
        let mut copies = Vec::new();
        let mut cards = Vec::new();
        for ((spruce, id, slot), s, shape, centre, d) in queue {
            let t = s.tree;
            // The shader interpolates at the physical eye, so tint never
            // steps with the worker's bins. Solo has no regional canopy.
            let tint = t.autumn.unwrap_or(t.colour);
            let root = anchor(s.root, tint, s.face);
            let [r, g, b] = s
                .target
                .map_or(tint, |v| v.round().to_array().map(|c| c as u8));
            let regional = u32::from_le_bytes([r, g, b, 0]) as f32;
            let look = Look::of(t.species.leaf);
            let brush = look.brush;
            let offset = if s.face.is_none() {
                Vec3::new(0.5, 0.5, 0.)
            } else {
                Vec3::ZERO
            };
            let position = |p: Vec3| body(p) + offset;
            let middle = position(centre);
            let start = result.records.len();
            let x = body(pose(t.pose, Vec3::X));
            let z = body(pose(t.pose, Vec3::Z));
            copies.push((
                (id, slot),
                TreeInstance {
                    words: [
                        root,
                        position(t.root).extend(7. + brush).to_array(),
                        [x.x, x.y, z.x, z.y],
                        middle.extend(start as f32).to_array(),
                    ],
                },
            ));
            for b in &shape.field {
                let p = position(t.root + pose(t.pose, b.c));
                let r = body(pose(t.pose, b.r)).abs();
                let mut record = TreeInstance {
                    words: [
                        root,
                        p.extend(spruce as f32).to_array(),
                        r.extend(0.).to_array(),
                        [regional, middle.x, middle.y, middle.z],
                    ],
                };
                if let cp_stream::FadeCmd::Ramp {
                    ramp,
                    start_level,
                    start_ms,
                    duration_ms,
                    ..
                } = fade(&s, t.pose.cell(t.tree.blocks[b.support]))
                {
                    record.set_child_ramp(
                        start_ms,
                        duration_ms,
                        start_level,
                        ramp == cp_stream::FadeRamp::Down,
                    );
                }
                result.records.push(record);
            }
            result.counts[spruce] += shape.field.len() as u32;
            if !s.visible || d > 74. {
                continue;
            }
            // Use the same distance ramps as the vertex shader, allowing
            // for the worker's eye bin. Each thinning keeps a stable subset.
            let ramp = |a: f32, b: f32| {
                let t = ((d - 4.6 - a) / (b - a)).clamp(0_f32, 1.);
                t * t * (3. - 2. * t)
            };
            let keep = 1. - 0.57 * ramp(15., 33.) - 0.20 * ramp(33., 57.);
            for (i, v) in shape.vertices.iter().enumerate() {
                let seed = i.wrapping_mul(2654435761) as u32;
                // A sparser species compares a stretched rank, so the
                // shader thins exactly the same subset without its density.
                let rank = ((seed >> 8) & 65535) as f32 / 65536. / look.density;
                if rank > keep {
                    continue;
                }
                let p = t.root + pose(t.pose, crown::xyz(v));
                let n = pose(t.pose, Vec3::new(v[4], v[5], v[6]));
                let ray = s.eye - p;
                let extent = 0.39 + 0.15 * (seed >> 24) as f32 / 255.;
                // Cover the face as well as the silhouette. Cull only
                // the back of the opaque core beyond the fade margin.
                if ray.dot(n) < -0.34 * ray.length() - 4.6 {
                    continue;
                }
                // Longer hanging twigs soften the foot of the crown.
                let drop = (-n.y).clamp(0., 1.);
                let sizes = [
                    look.size[0] * extent,
                    (look.size[1] + look.hang * drop) * extent,
                    (seed & 255) as f32,
                    rank,
                ];
                let card = TreeInstance {
                    words: [
                        root,
                        position(p).extend(2. + brush).to_array(),
                        sizes,
                        body(n).extend((start + v[7] as usize) as f32).to_array(),
                    ],
                };
                cards.push(((d.to_bits(), seed), card));
            }
        }
        // Keep the entire close outline. A permutation breaks ties around
        // the perimeter rather than shaving off the top of a distant tree.
        let edits = result.view().edits.unwrap_or(TreeMesh::EMPTY);
        let fixed = cp_render::voxel::CROWN_PAINT_BYTES
            + if index == 0 {
                tree_bytes([EMPTY, edits], 0)
            } else {
                base_bytes + tree_bytes([edits, TreeMesh::EMPTY], 0)
            };
        let required = fixed + 64 * (result.records.len() + copies.len()) as u64;
        if required > LIMIT {
            return Err(failure(format!(
                "crown buffers require {required} bytes, limit {LIMIT}"
            )));
        }
        let cap = CARD_BUDGET.min(((LIMIT - required) / 64) as usize);
        if cards.len() > cap {
            cards.select_nth_unstable_by_key(cap, |c| c.0);
            cards.truncate(cap);
        }
        result.rim = cards.len() as u32;
        result.records.extend(cards.into_iter().map(|c| c.1));
        copies.sort_by_key(|c| c.0);
        result.records.extend(copies.into_iter().map(|c| c.1));
        result.bytes = required + 64 * u64::from(result.rim);
        Ok(result)
    }
}
