//! The display set and the exact wall-mask rule (STREAMING.md §5.3, I10).
//!
//! The display set D holds every node that covers space on screen now: the established cut
//! leaves (drawn or void) and, for every family whose ramp runs, its parent and its eight
//! children. A node's role in D is Leaf, Parent(f) or Child(f).
//!
//! Bit f of a drawn chunk C (level L) is ON iff C's uploaded mesh has wall quads on f and some
//! member M of D shares a face area of positive measure with C across f (C's same-level
//! neighbour K, K's ancestor in D, or K's descendants in D on the shared face) such that
//! (a) `level(M) ≠ L`, (b) M is not solid towards C, and (c) M and C are not the parent and a
//! child of one fading family. Space outside the root set holds no node.
//!
//! **Solid towards C** refines the contract's "M's class is Opaque" (a recorded deviation,
//! E3 gate repair): M is solid towards C when its class is Opaque, or when every boundary cell
//! of M on the face area it shares with C shows a cube of the opaque layer
//! ([`MeshSummary::solid_faces`](crate::seam::MeshSummary::solid_faces): the quadrant of M's
//! face that holds C when M is coarser, M's whole face when M is finer). C's wall quads on that
//! face then lie behind M's cubes exactly as they do behind an Opaque chunk, so the wall closes
//! nothing. With the class alone every opaque chunk below a surface chunk of another level kept
//! its walls (the surface chunk is Mixed, though its lower half is rock): up to 1,300 walls-only
//! chunks stayed resident on the routes, a quarter of the resident budget, and pushed the count
//! into the admission limit (gates A2 and A4).
//!
//! Every query takes a hypothetical family `hypo` (or [`NONE`]): it is treated as if its ramp
//! ran, which gives the "fade configuration" a preparing family must be ready for (§7.6).

use cp_core::coords::LodKey;
use cp_core::face::Face;

use crate::octree::NONE;
use crate::sink::WallBits;
use crate::streamer::Core;

/// A node's role in the display set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Not in the display set.
    Out,
    /// An established cut leaf.
    Leaf,
    /// The parent of family `f` whose ramp runs.
    Parent(u32),
    /// A child of family `f` whose ramp runs.
    Child(u32),
}

impl Role {
    /// True for members of the display set.
    pub(crate) fn is_in(self) -> bool {
        self != Self::Out
    }
}

/// True when two roles can be shown together: they are not the parent and a child of one family.
pub(crate) fn coexist(a: Role, b: Role) -> bool {
    !matches!(
        (a, b),
        (Role::Child(f), Role::Parent(g)) | (Role::Parent(g), Role::Child(f)) if f == g
    )
}

/// True when the display-set member `m` with the solid face quadrants `solid` shows cubes of
/// the opaque layer on the whole face area it shares with the chunk `c` across `face` of `c`
/// (the caller found `m` across that face, at another level).
pub(crate) fn solid_towards(c: LodKey, face: Face, m: LodKey, solid: u32) -> bool {
    let back = face.opposite();
    let bits = (solid >> (4 * cp_mesh::storage_slot(back))) & 0xf;
    if m.level <= c.level {
        // A finer member lies with its whole face on C's.
        return bits == 0xf;
    }
    // A coarser member: the quadrant of its face that holds C's neighbour across `face`.
    let k = LodKey::new(c.level, c.pos + face.normal());
    let Some(child) = k.ancestor_at(m.level - 1) else {
        return false;
    };
    let offset = child.pos - m.pos * 2;
    let (u, v) = (offset[back.u_axis()], offset[back.v_axis()]);
    if !(0..2).contains(&u) || !(0..2).contains(&v) {
        return false;
    }
    bits & (1 << (u + 2 * v)) != 0
}

/// The children of a node on its face `face` (offset 1 on the axis for positive faces).
fn face_octants(face: Face) -> impl Iterator<Item = usize> {
    let axis = face.axis();
    let side = i32::from(!face.is_negative());
    (0..8).filter(move |&octant| LodKey::octant_offset(octant)[axis] == side)
}

impl<M: Clone + Send + 'static> Core<M> {
    /// True when family slot `f` counts as ramping (its ramp runs, or it is the hypothesis).
    fn ramping(&self, f: u32, hypo: u32) -> bool {
        f != NONE && (f == hypo || self.family(f).is_some_and(|family| family.ramp.is_some()))
    }

    /// The role of node `n` in the display set (with the hypothetical family `hypo`).
    pub(crate) fn role(&self, n: u32, hypo: u32) -> Role {
        let node = self.tree.node(n);
        if self.ramping(node.family, hypo) {
            return Role::Parent(node.family);
        }
        if node.parent != NONE {
            let pf = self.tree.node(node.parent).family;
            if self.ramping(pf, hypo) {
                return Role::Child(pf);
            }
        }
        if node.in_cut { Role::Leaf } else { Role::Out }
    }

    /// True when the children of `n` may hold display-set members.
    fn descends(&self, n: u32, hypo: u32) -> bool {
        let node = self.tree.node(n);
        node.children != NONE && (node.split || (node.family != NONE && node.family == hypo))
    }

    /// Calls `visit(m, role)` for every display-set member sharing a face area with node `c`
    /// across `face`, until `visit` returns true; returns whether it did.
    pub(crate) fn across(
        &self,
        c: u32,
        face: Face,
        hypo: u32,
        visit: &mut dyn FnMut(u32, Role) -> bool,
    ) -> bool {
        let cn = self.tree.node(c);
        let grid = &self.grids[usize::from(cn.grid)];
        let k = LodKey::new(cn.key.level, cn.key.pos + face.normal());
        let Some(root) = grid.root_of(k) else {
            return false;
        };
        let level = k.level;
        // Ancestors of K (and K itself) from the root down.
        let mut x = root;
        loop {
            let xn = self.tree.node(x);
            if !xn.key.contains(&cn.key) {
                let role = self.role(x, hypo);
                if role.is_in() && visit(x, role) {
                    return true;
                }
            }
            if xn.key.level == level {
                break;
            }
            if !self.descends(x, hypo) {
                return false;
            }
            let Some(next) = k.ancestor_at(xn.key.level - 1) else {
                return false;
            };
            x = self.tree.child(x, next.octant());
        }
        // Descendants of K on the face towards C.
        let back = face.opposite();
        let mut stack = [0_u32; 64];
        let mut top = 0;
        stack[0] = x;
        top += 1;
        while top > 0 {
            top -= 1;
            let y = stack[top];
            if !self.descends(y, hypo) {
                continue;
            }
            for octant in face_octants(back) {
                let z = self.tree.child(y, octant);
                let role = self.role(z, hypo);
                if role.is_in() && visit(z, role) {
                    return true;
                }
                if top < stack.len() {
                    stack[top] = z;
                    top += 1;
                }
            }
        }
        false
    }

    /// The exact wall mask of node `c` (§5.3) for its role in the display set, with `hypo`.
    pub(crate) fn mask_rule(&self, c: u32, hypo: u32) -> WallBits {
        let cn = self.tree.node(c);
        let walls = cn.wall_faces();
        if walls == 0 {
            return WallBits::NONE;
        }
        let own = self.role(c, hypo);
        if !own.is_in() {
            return WallBits::NONE;
        }
        let (key, level) = (cn.key, cn.key.level);
        let mut mask = WallBits::NONE;
        for face in WallBits(walls).faces() {
            let on = self.across(c, face, hypo, &mut |m, role| {
                let mn = self.tree.node(m);
                mn.key.level != level
                    && coexist(own, role)
                    && !solid_towards(key, face, mn.key, mn.solid_faces())
            });
            if on {
                mask = mask.with(face);
            }
        }
        mask
    }

    /// Pushes every display-set member sharing a face with `n` (in the current display set and
    /// with `hypo`) into `out`.
    pub(crate) fn adjacent(&self, n: u32, hypo: u32, out: &mut Vec<u32>) {
        for face in Face::ALL {
            self.across(n, face, hypo, &mut |m, _| {
                out.push(m);
                false
            });
        }
    }

    /// Marks `n` and every display-set member sharing a face with it for display recomputation.
    pub(crate) fn mark_around(&mut self, n: u32) {
        let mut around = core::mem::take(&mut self.scratch);
        around.clear();
        around.push(n);
        self.adjacent(n, NONE, &mut around);
        for &m in &around {
            self.mark_dirty(m);
        }
        self.scratch = around;
    }

    /// Marks node `n` for display recomputation at the end of the frame.
    pub(crate) fn mark_dirty(&mut self, n: u32) {
        let node = self.tree.node_mut(n);
        if !node.dirty {
            node.dirty = true;
            self.dirty.push(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use cp_core::coords::LodKey;
    use cp_core::face::Face;
    use cp_core::hash::Rng;
    use cp_core::math::IVec3;

    use super::solid_towards;

    /// The quadrants of `m`'s face towards `c` that share an area with `c`'s face, by boxes.
    fn shared_quadrants(c: LodKey, face: Face, m: LodKey) -> Vec<usize> {
        let (a, b) = (c.aabb_voxels(), m.aabb_voxels());
        let back = face.opposite();
        let half = (b.max[back.u_axis()] - b.min[back.u_axis()]) / 2;
        (0..4_usize)
            .filter(|q| {
                [(back.u_axis(), q & 1), (back.v_axis(), q >> 1)]
                    .iter()
                    .all(|&(axis, h)| {
                        let lo = b.min[axis] + half * h as i32;
                        a.min[axis].max(lo) < a.max[axis].min(lo + half)
                    })
            })
            .collect()
    }

    #[test]
    fn solid_towards_reads_the_shared_quadrants() {
        let mut rng = Rng::new(77, 3);
        let mut checked = 0;
        for _ in 0..4000 {
            let level = rng.range_u32(0, 6) as u8;
            let pos = IVec3::new(
                rng.range_u32(0, 64) as i32 - 32,
                rng.range_u32(0, 64) as i32 - 32,
                rng.range_u32(0, 64) as i32 - 32,
            );
            let c = LodKey::new(level, pos);
            let face = Face::ALL[rng.range_u32(0, 6) as usize];
            let k = LodKey::new(level, pos + face.normal());
            // A coarser member (an ancestor of the neighbour that does not hold C) or a finer
            // one (a descendant of the neighbour on the shared face).
            let m = if rng.range_u32(0, 2) == 0 {
                let Some(m) = k.ancestor_at(level + 1 + rng.range_u32(0, 3) as u8) else {
                    continue;
                };
                if m.contains(&c) {
                    continue;
                }
                m
            } else {
                if level == 0 {
                    continue;
                }
                // The child of K on the face towards C, at a random place on it.
                let mut offset = IVec3::new(
                    rng.range_u32(0, 2) as i32,
                    rng.range_u32(0, 2) as i32,
                    rng.range_u32(0, 2) as i32,
                );
                offset[face.axis()] = i32::from(face.is_negative());
                LodKey::new(level - 1, k.pos * 2 + offset)
            };
            let quadrants = shared_quadrants(c, face, m);
            assert!(!quadrants.is_empty(), "{c:?} {face:?} {m:?}");
            let slot = cp_mesh::storage_slot(face.opposite());
            let solid = rng.next_u64() as u32 & 0x00ff_ffff;
            let expected = quadrants.iter().all(|q| solid & (1 << (4 * slot + q)) != 0);
            assert_eq!(solid_towards(c, face, m.to_owned(), solid), expected);
            // Bits of other faces never matter; all bits of the face always do.
            assert!(solid_towards(c, face, m, 0xf << (4 * slot)));
            assert!(!solid_towards(
                c,
                face,
                m,
                !(0xf << (4 * slot)) & 0x00ff_ffff
            ));
            checked += 1;
        }
        assert!(checked > 2000);
    }
}
