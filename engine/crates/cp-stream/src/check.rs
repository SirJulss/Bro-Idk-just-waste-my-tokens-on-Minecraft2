//! Invariant checks (STREAMING.md §7.1 step 10): coverage (I9), drawn ⇒ ready, wall masks (I10)
//! against an independent reference, families, caps (I7); and the comparison of the incremental
//! walk with a full walk (§7.5).

use std::fmt;

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::ids::GridId;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::octree::{Content, NONE};
use crate::sink::{FadeCmd, FadeRole, WallBits};
use crate::streamer::Core;
use crate::walls::{Role, coexist};

/// A violated invariant.
#[derive(Clone, Debug, PartialEq)]
pub enum InvariantError {
    /// A point of a root box is not covered exactly once (I9).
    Coverage {
        /// The grid.
        grid: GridId,
        /// The node where the check failed.
        key: LodKey,
        /// What is wrong.
        detail: &'static str,
    },
    /// A drawn chunk is not resident or shows the wrong fade.
    NotReady {
        /// The grid.
        grid: GridId,
        /// The chunk.
        key: LodKey,
        /// What is wrong.
        detail: &'static str,
    },
    /// A held chunk's wall mask differs from the rule of §5.3 (I10).
    Mask {
        /// The grid.
        grid: GridId,
        /// The chunk.
        key: LodKey,
        /// The mask of the rule.
        expected: WallBits,
        /// The mask the sink shows.
        shown: WallBits,
    },
    /// A family's members do not carry identical ramps with opposite roles, or families nest.
    Family {
        /// The grid.
        grid: GridId,
        /// The family's parent.
        parent: LodKey,
        /// What is wrong.
        detail: &'static str,
    },
    /// A hard cap was exceeded (I7).
    Caps {
        /// Chunks held by the sink.
        resident: u32,
        /// Drawn chunks in the Primary frustum.
        in_frustum: u32,
    },
    /// Drawn chunks left the sink while they kept a threshold.
    RemovedWhileDrawn {
        /// How many times it happened.
        count: u64,
    },
    /// The incremental walk decided differently from a fresh evaluation.
    Walk {
        /// The grid.
        grid: GridId,
        /// The node.
        key: LodKey,
        /// Its stored error.
        incremental: f64,
        /// The fresh error.
        full: f64,
    },
}

impl fmt::Display for InvariantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Coverage { grid, key, detail } => {
                write!(f, "coverage of {grid:?} at {key:?}: {detail}")
            }
            Self::NotReady { grid, key, detail } => {
                write!(f, "drawn chunk {key:?} of {grid:?} not ready: {detail}")
            }
            Self::Mask {
                grid,
                key,
                expected,
                shown,
            } => write!(
                f,
                "wall mask of {key:?} of {grid:?}: rule {:#08b}, shown {:#08b}",
                expected.0, shown.0
            ),
            Self::Family {
                grid,
                parent,
                detail,
            } => {
                write!(f, "family of {parent:?} of {grid:?}: {detail}")
            }
            Self::Caps {
                resident,
                in_frustum,
            } => write!(
                f,
                "caps exceeded: {resident} resident, {in_frustum} in frustum"
            ),
            Self::RemovedWhileDrawn { count } => {
                write!(
                    f,
                    "{count} drawn chunks left the sink while keeping a threshold"
                )
            }
            Self::Walk {
                grid,
                key,
                incremental,
                full,
            } => write!(
                f,
                "walk of {grid:?} at {key:?}: incremental e {incremental}, full walk e {full}"
            ),
        }
    }
}

impl std::error::Error for InvariantError {}

/// A display-set member as the reference sees it.
#[derive(Clone, Copy)]
struct Member {
    role: Role,
    /// `Node::solid_faces`: every quadrant for an Opaque chunk.
    solid: u32,
}

/// True when every quadrant of the face of `m` towards `c` (across `face` of `c`) that shares
/// an area with `c`'s face is solid in `solid` (box geometry, no key arithmetic).
fn solid_on_shared_area(c: LodKey, face: Face, m: LodKey, solid: u32) -> bool {
    let a = c.aabb_voxels();
    let b = m.aabb_voxels();
    let back = face.opposite();
    let (u_axis, v_axis) = (back.u_axis(), back.v_axis());
    let half = (b.max[u_axis] - b.min[u_axis]) / 2;
    (0..4_usize).all(|q| {
        let lo = [
            b.min[u_axis] + half * (q & 1) as i32,
            b.min[v_axis] + half * (q >> 1) as i32,
        ];
        let overlaps = [u_axis, v_axis]
            .iter()
            .zip(lo)
            .all(|(&axis, lo)| a.min[axis].max(lo) < a.max[axis].min(lo + half));
        !overlaps || solid & (1 << (4 * cp_mesh::storage_slot(back) + q)) != 0
    })
}

impl<M: Clone + Send + 'static> Core<M> {
    /// True when node `n` draws something when held: regular quads, or walls of its mask.
    fn draws(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        node.is_meshed() || (node.is_dormant() && !self.mask_rule(n, NONE).is_empty())
    }

    /// See [`crate::Streamer::validate`].
    pub(crate) fn validate(&self) -> Result<(), InvariantError> {
        if self.stats.removed_while_drawn > 0 {
            return Err(InvariantError::RemovedWhileDrawn {
                count: self.stats.removed_while_drawn,
            });
        }
        for g in 0..self.grids.len() {
            for &root in &self.grids[g].roots {
                if root != NONE {
                    self.cover(g, root)?;
                }
            }
            self.check_masks(g)?;
        }
        // Caps last: every structural violation is reported before a cap overshoot.
        if self.resident_count > self.config.max_resident
            || self.in_frustum_count > self.config.max_in_frustum
        {
            return Err(InvariantError::Caps {
                resident: self.resident_count,
                in_frustum: self.in_frustum_count,
            });
        }
        Ok(())
    }

    fn coverage(&self, g: usize, n: u32, detail: &'static str) -> InvariantError {
        InvariantError::Coverage {
            grid: self.grids[g].desc.grid,
            key: self.tree.node(n).key,
            detail,
        }
    }

    fn not_ready(&self, g: usize, n: u32, detail: &'static str) -> InvariantError {
        InvariantError::NotReady {
            grid: self.grids[g].desc.grid,
            key: self.tree.node(n).key,
            detail,
        }
    }

    /// Coverage and readiness below node `n`.
    fn cover(&self, g: usize, n: u32) -> Result<(), InvariantError> {
        let node = self.tree.node(n);
        let bootstrap = self.grids[g].bootstrap;
        let role = self.role(n, NONE);
        if let Role::Parent(f) = role {
            let Some(ramp) = self.family(f).and_then(|family| family.ramp) else {
                return Err(self.coverage(g, n, "parent role without a ramp"));
            };
            let forced = self.forced.iter().any(|(h, _)| *h == f);
            let Some(children) = self.tree.children(n) else {
                return Err(self.coverage(g, n, "fading parent without children"));
            };
            let members = core::iter::once((n, FadeRole::Parent))
                .chain(children.iter().map(|&c| (c, FadeRole::Child)));
            for (m, fade_role) in members {
                let member = self.tree.node(m);
                if fade_role == FadeRole::Child {
                    if member.split || member.children != NONE && self.subtree_ramps(m) {
                        return Err(InvariantError::Family {
                            grid: self.grids[g].desc.grid,
                            parent: node.key,
                            detail: "nested families",
                        });
                    }
                    if self.role(m, NONE) != Role::Child(f) {
                        return Err(self.coverage(g, m, "fading child outside its family"));
                    }
                }
                if self.draws(m) {
                    if member.sink.is_none() || !member.resident {
                        return Err(self.not_ready(g, m, "fading member not resident"));
                    }
                    if !forced && member.shown.fade != ramp.fade(fade_role) {
                        return Err(InvariantError::Family {
                            grid: self.grids[g].desc.grid,
                            parent: node.key,
                            detail: "members do not carry the family's ramp",
                        });
                    }
                } else if member.sink.is_some()
                    && !forced
                    && member.shown.fade != ramp.fade(fade_role)
                    && member.shown.fade != FadeCmd::Hidden
                {
                    return Err(InvariantError::Family {
                        grid: self.grids[g].desc.grid,
                        parent: node.key,
                        detail: "held member without the family's ramp",
                    });
                }
            }
            return Ok(());
        }
        if node.split {
            let Some(children) = self.tree.children(n) else {
                return Err(self.coverage(g, n, "split node without children"));
            };
            for c in children {
                self.cover(g, c)?;
            }
            return Ok(());
        }
        if role != Role::Leaf {
            return Err(self.coverage(g, n, "a leaf below a split node is not in the cut"));
        }
        if !node.content.is_known()
            || matches!(node.content, Content::Cached { .. }) && self.draws(n)
        {
            if bootstrap {
                return Ok(());
            }
            return Err(self.not_ready(g, n, "cut leaf without content"));
        }
        if self.draws(n) {
            if node.sink.is_none() || !node.resident {
                if bootstrap {
                    return Ok(());
                }
                return Err(self.not_ready(g, n, "drawn leaf not resident"));
            }
            if node.shown.fade != FadeCmd::Full {
                return Err(self.not_ready(g, n, "cut leaf not shown Full"));
            }
        }
        Ok(())
    }

    fn subtree_ramps(&self, n: u32) -> bool {
        self.tree.children(n).is_some_and(|children| {
            children
                .iter()
                .any(|&c| self.is_ramping(self.tree.node(c).family) || self.subtree_ramps(c))
        })
    }

    /// Compares every held chunk's mask with the reference rule.
    fn check_masks(&self, g: usize) -> Result<(), InvariantError> {
        let grid = &self.grids[g];
        let root_level = grid.desc.roots.level;
        let mut members: FxHashMap<LodKey, Member> = FxHashMap::default();
        let mut interior: FxHashSet<LodKey> = FxHashSet::default();
        for (n, node) in self.tree.nodes.iter().enumerate() {
            if !node.alive || usize::from(node.grid) != g {
                continue;
            }
            let role = self.role(n as u32, NONE);
            if !role.is_in() {
                continue;
            }
            members.insert(
                node.key,
                Member {
                    role,
                    solid: node.solid_faces(),
                },
            );
            let mut key = node.key;
            while key.level < root_level {
                let Some(parent) = key.parent() else {
                    break;
                };
                interior.insert(parent);
                key = parent;
            }
        }
        for &n in &self.held {
            let node = self.tree.node(n);
            if usize::from(node.grid) != g || node.removing {
                continue;
            }
            let role = self.role(n, NONE);
            let forced = matches!(role, Role::Parent(f) | Role::Child(f) if self.forced.iter().any(|(h, _)| *h == f));
            if forced {
                continue;
            }
            let expected = if role.is_in() {
                self.reference_mask(g, n, role, &members, &interior)
            } else {
                WallBits::NONE
            };
            if node.shown.walls != expected {
                return Err(InvariantError::Mask {
                    grid: grid.desc.grid,
                    key: node.key,
                    expected,
                    shown: node.shown.walls,
                });
            }
        }
        Ok(())
    }

    /// The wall rule from the display-set members alone (key arithmetic and box geometry, no
    /// octree navigation).
    fn reference_mask(
        &self,
        g: usize,
        n: u32,
        role: Role,
        members: &FxHashMap<LodKey, Member>,
        interior: &FxHashSet<LodKey>,
    ) -> WallBits {
        let node = self.tree.node(n);
        let roots = self.grids[g].desc.roots;
        let key = node.key;
        let mut mask = WallBits::NONE;
        for face in WallBits(node.wall_faces()).faces() {
            let k = LodKey::new(key.level, key.pos + face.normal());
            if !roots.contains(k) {
                continue;
            }
            let qualifies = |m: LodKey, member: &Member| {
                m.level != key.level
                    && coexist(role, member.role)
                    && shares_face(key, face, m)
                    && !solid_on_shared_area(key, face, m, member.solid)
            };
            let mut on = false;
            for level in k.level..=roots.level {
                let Some(a) = k.ancestor_at(level) else {
                    break;
                };
                if a.contains(&key) {
                    continue;
                }
                if let Some(member) = members.get(&a)
                    && qualifies(a, member)
                {
                    on = true;
                    break;
                }
            }
            if !on && interior.contains(&k) {
                let back = face.opposite();
                let mut stack = vec![k];
                while let Some(y) = stack.pop() {
                    if y.level == 0 {
                        continue;
                    }
                    for child in y.children() {
                        if !shares_face(key, face, child) {
                            continue;
                        }
                        debug_assert!(child_on(y, child, back));
                        if let Some(member) = members.get(&child)
                            && qualifies(child, member)
                        {
                            on = true;
                            break;
                        }
                        if interior.contains(&child) {
                            stack.push(child);
                        }
                    }
                    if on {
                        break;
                    }
                }
            }
            if on {
                mask = mask.with(face);
            }
        }
        mask
    }

    /// See [`crate::Streamer::check_walk`].
    pub(crate) fn check_walk(&self) -> Result<(), InvariantError> {
        if !self.walk.complete || self.walk.full {
            return Ok(());
        }
        let merge = self.config.merge_factor();
        for (n, node) in self.tree.nodes.iter().enumerate() {
            if !node.alive
                || node.next_check <= self.grids[usize::from(node.grid)].odo.at(node.key.level)
            {
                continue;
            }
            let n = n as u32;
            let (fresh, never) = self.eval_node(n, Some(node.occluded));
            let split = self.target_split(n);
            let decide = |e: f64, never: bool| {
                if split {
                    e * merge < 1.0
                } else {
                    !never && self.splits_at(n, e)
                }
            };
            if decide(node.e, node.never_split) != decide(fresh.e, never) {
                return Err(InvariantError::Walk {
                    grid: self.grids[usize::from(node.grid)].desc.grid,
                    key: node.key,
                    incremental: node.e,
                    full: fresh.e,
                });
            }
        }
        Ok(())
    }
}

/// True when `child` touches the face `face` of its parent `parent`.
fn child_on(parent: LodKey, child: LodKey, face: Face) -> bool {
    let axis = face.axis();
    let offset = child.pos[axis] - 2 * parent.pos[axis];
    offset == i32::from(!face.is_negative())
}

/// True when the voxel box of `m` shares a face area of positive measure with the box of `c`
/// across `c`'s face `face`.
fn shares_face(c: LodKey, face: Face, m: LodKey) -> bool {
    let a = c.aabb_voxels();
    let b = m.aabb_voxels();
    let axis = face.axis();
    let touching = if face.is_negative() {
        b.max[axis] == a.min[axis]
    } else {
        b.min[axis] == a.max[axis]
    };
    touching
        && (0..3)
            .filter(|&i| i != axis)
            .all(|i| a.min[i].max(b.min[i]) < a.max[i].min(b.max[i]))
}
