//! Land-owned templates. A site is accepted by the same L0 rules at every level.
//! Rendering instances borrow the exact template, pose and root used by the fill.
use super::*;
use crate::{
    TerrainPalette, WorldgenError,
    config_hash::ConfigHasher,
    growth::{Habit, Pose, Template, VARIANTS},
};
use cp_core::hash::{hash_ivec3, hash_str};
use std::sync::{
    OnceLock,
    atomic::{AtomicI32, Ordering},
};

#[cfg(test)]
mod tests;

pub(in crate::land) const KEYS: [&str; 5] = ["oak", "spruce", "birch", "cherry", "bush"];

// Check every template once against the classification and crop bounds.
// The coarse rule accepts a centre up to 0.4 cells beyond the crown,
// plus half a metre for rounding the root to the ground.
pub(in crate::land) const MAX_RADIUS: i32 = 12;
pub(in crate::land) const TOP: f64 = 37.;

// The cover supporting distant crowns is expensive on cliffs. Overlapping
// families, vertical cuts and return trips ask for the same support row.
// Memoise only that integer in the immutable render snapshot. One face is
// allocated on first use, with at most 321 columns per side at the finest
// retained level. Neither plain probes nor a different seed share the rows.
#[derive(Debug)]
pub(in crate::land) struct CanopyRows {
    level: u8,
    first: i64,
    side: usize,
    faces: [OnceLock<Box<[AtomicI32]>>; 6],
}

impl CanopyRows {
    pub(in crate::land) fn new(frame: CubeFrame, level: u8) -> Option<Self> {
        let first = (frame.offset() - frame.half_edge_i()) >> level;
        let end = ((frame.offset() + frame.half_edge_i() - 1) >> level) + 1;
        let side = (end - first) as usize;
        (side <= 321).then(|| Self {
            level,
            first,
            side,
            faces: Default::default(),
        })
    }

    pub(in crate::land) fn at(
        &self,
        face: Face,
        x: i64,
        z: i64,
        sample: impl FnOnce() -> i64,
    ) -> i64 {
        let slots = self.faces[face.index()].get_or_init(|| {
            std::iter::repeat_with(|| AtomicI32::new(i32::MIN))
                .take(self.side * self.side)
                .collect()
        });
        let i = (x - self.first) as usize + (z - self.first) as usize * self.side;
        // The entire result fits in one word. Racing fills produce identical
        // values, and no other data is published with this store.
        let slot = &slots[i];
        let row = slot.load(Ordering::Relaxed);
        if row != i32::MIN {
            return i64::from(row);
        }
        let row = sample();
        slot.store(
            i32::try_from(row).expect("coarse support fits the root lattice"),
            Ordering::Relaxed,
        );
        row
    }
}

impl LandSource {
    pub(in crate::land) fn canopy_grid(&self, level: u8) -> Option<&CanopyRows> {
        self.canopy_rows.iter().find(|grid| grid.level == level)
    }
}

/// Generated once when the land definition loads. Cloning the land shares
/// this table. Its identity includes all growth inputs in species order.
#[derive(Debug)]
pub struct Forest {
    species: Vec<[Template; VARIANTS]>,
    autumn: String,
    height: [f64; 5],
    hash: u64,
}

impl Forest {
    pub(in crate::land) fn grow(
        autumn: &str,
        habits: [Habit; 5],
    ) -> Result<Self, (usize, WorldgenError)> {
        let mut h = ConfigHasher::new("growth.v1");
        h.str(autumn);
        let mut species = Vec::new();
        let mut height = [0.; 5];
        for (i, habit) in habits.into_iter().enumerate() {
            let key = KEYS[i];
            let templates = habit.grow(key).map_err(|e| (i, e))?;
            h.str(key)
                .u32(habit.crown as u32)
                .f64(habit.height[0])
                .f64(habit.height[1])
                .f64(habit.radius)
                .f64(habit.fork)
                .u32(habit.diameter[0])
                .u32(habit.diameter[1])
                .f64(habit.angle_deg)
                .f64(habit.gnarl)
                .u32(habit.points)
                .f64(habit.influence)
                .f64(habit.kill)
                .f64(habit.lump)
                .f64(habit.aspect)
                .f64(habit.leaves_per_m2);
            for t in &templates {
                let crown_height = t.lumps.iter().map(|l| l.centre.y + l.radii.y).fold(0., max)
                    - f64::from(t.buried);
                height[i] += crown_height / VARIANTS as f64;
                if t.blocks
                    .iter()
                    .any(|b| b.x.abs().max(b.z.abs()) > MAX_RADIUS || b.y - t.buried >= 34)
                    || crown_height > TOP - 2.5
                    || radius(t) > f64::from(MAX_RADIUS)
                {
                    return Err((
                        i,
                        WorldgenError::InvalidConfig(format!(
                            "{key} exceeds the land tree envelope"
                        )),
                    ));
                }
            }
            species.push(templates);
        }
        Ok(Self {
            species,
            autumn: autumn.to_owned(),
            height,
            hash: h.finish(),
        })
    }

    pub(in crate::land) fn hash_into(&self, h: &mut ConfigHasher) {
        h.str("forest").u32(1).u64(self.hash);
    }

    pub(in crate::land) fn autumn(&self, form: &str) -> bool {
        form == self.autumn
    }

    pub(super) fn canopy_height(&self, species: Species) -> f64 {
        self.height[slot(species)]
    }

    pub(in crate::land) fn far_lift(&self) -> f64 {
        self.height.iter().copied().fold(0., max)
    }
}

fn radius(t: &Template) -> f64 {
    t.lumps
        .iter()
        .map(|l| max(l.centre.x.abs() + l.radii.x, l.centre.z.abs() + l.radii.z))
        .fold(0., max)
}

fn slot(species: Species) -> usize {
    match species {
        Species::Oak => 0,
        Species::Spruce => 1,
        Species::Birch => 2,
        Species::Cherry => 3,
    }
}

/// The root voxel is in absolute lattice coordinates, including burial.
/// Apply `pose` first. In the face chart x runs along u, z along v,
/// y along the signed outward normal. The root cell is offset zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrownTree<'a> {
    /// Lowest central log, in metre cells.
    pub root: IVec3,
    /// Shared species stratum.
    pub tree: &'a Template,
    /// Oak, spruce, birch, cherry, bush in file order.
    pub kind: usize,
    /// Index in the species table. Use with `LandSource::grown_template`.
    pub variant: usize,
    /// Quarter-turn and mirror in the horizontal plane.
    pub pose: Pose,
    /// Index into the species or autumn palette.
    pub hue: usize,
    /// Broadleaf tree on the designated autumn landform.
    pub autumn: bool,
}

impl GrownTree<'_> {
    pub(super) fn info(self, face: Face) -> TreeInfo {
        let species = [
            Species::Oak,
            Species::Spruce,
            Species::Birch,
            Species::Cherry,
            Species::Oak,
        ][self.kind];
        let bush = self.kind == 4;
        let trunk = self
            .tree
            .blocks
            .iter()
            .filter(|b| b.x == 0 && b.z == 0)
            .count() as i32;
        TreeInfo {
            base: self.root + self.tree.buried * face.normal(),
            trunk_height: if bush { 0 } else { trunk - self.tree.buried },
            crown_radius_halves: (2. * radius(self.tree)).ceil() as i32,
            kind: if bush {
                FeatureKind::Bush(species)
            } else {
                FeatureKind::Tree(species)
            },
        }
    }

    fn local_root(self, face: Face) -> [i64; 3] {
        CubeFrame::to_local(face, self.root.to_array().map(i64::from))
    }

    pub(super) fn logs(
        self,
        face: Face,
        pal: &TerrainPalette,
        mut put: impl FnMut([i64; 3], BlockStateId),
    ) {
        let id = [
            pal.log,
            pal.log_spruce,
            pal.log_birch,
            pal.log_cherry,
            pal.log,
        ][self.kind];
        let root = self.local_root(face);
        for &block in &self.tree.blocks {
            let d = self.pose.cell(block);
            put(std::array::from_fn(|i| root[i] + i64::from(d[i])), id);
        }
    }

    // L1 and L2 retain the actual terminal masses in their posed locations.
    // Always include the supporting cell, even for the short spruce leader.
    pub(super) fn crowns(
        self,
        face: Face,
        pal: &TerrainPalette,
        canvas: &mut Canvas<'_>,
        writable: &impl Fn(i64, i64, i64) -> bool,
    ) {
        let l = canvas.level;
        let id = [
            pal.leaves,
            pal.leaves_spruce,
            pal.leaves_birch,
            pal.leaves_cherry,
            pal.leaves,
        ][self.kind];
        let b = canvas.region;
        let root = self.local_root(face);
        let pitch = f64::from(1u32 << l);
        for lump in &self.tree.lumps {
            let centre = DVec3::from_array(root.map(|k| k as f64))
                + DVec3::new(0.5, 0., 0.5)
                + self.pose.point(lump.centre);
            let r = self.pose.point(lump.radii).abs() + DVec3::splat(0.4 * pitch);
            let from = (centre - r) / pitch - 0.5;
            let to = (centre + r) / pitch - 0.5;
            let range = |i: usize| {
                (from[i].ceil() as i64).max(b.min[i])..(to[i].floor() as i64 + 1).min(b.max[i])
            };
            let support = self.pose.cell(self.tree.blocks[lump.support]);
            let cell = std::array::from_fn::<_, 3, _>(|i| (root[i] + i64::from(support[i])) >> l);
            if b.contains(cell) && writable(cell[0], cell[1], cell[2]) {
                canvas.out[b.index(cell[0], cell[1], cell[2])] = id;
            }
            for z in range(2) {
                for y in range(1) {
                    for x in range(0) {
                        let p = DVec3::new(x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5) * pitch;
                        if ((p - centre) / r).length_squared() <= 1. && writable(x, y, z) {
                            canvas.out[b.index(x, y, z)] = id;
                        }
                    }
                }
            }
        }
    }
}

impl Site {
    pub(super) fn grow<'a>(&self, forest: &'a Forest, face: Face, seed: u64) -> GrownTree<'a> {
        let base = IVec3::from_array(CubeFrame::to_lattice(face, self.base).map(|k| k as i32));
        let (_, pose) = Pose::at(seed, base);
        let mut rng = Rng::new(hash_ivec3(seed, base), hash_str("tree.hue"));
        let kind = if self.bush { 4 } else { slot(self.species) };
        let index = (self.size * (VARIANTS - 1) as f64).round() as usize;
        let tree = &forest.species[kind][index];
        GrownTree {
            root: base - tree.buried * face.normal(),
            tree,
            kind,
            variant: index,
            pose,
            hue: rng.range_u32(0, 3) as usize,
            autumn: self.autumn && self.species != Species::Spruce,
        }
    }
}

// One eligible site per jittered 24 m square, addressed using Euclidean
// division so negative charts have precisely the same 3 by 3 partition.
pub(super) fn large(seed: u64, [x, z]: [i64; 2]) -> bool {
    let k = hash_combine(
        hash_combine(seed, x.div_euclid(3) as u64),
        z.div_euclid(3) as u64,
    );
    let mut rng = Rng::new(k, hash_str("tree.large"));
    x.rem_euclid(3) + 3 * z.rem_euclid(3) == i64::from(rng.range_u32(0, 9))
}

impl LandSource {
    /// Whether this land uses the separate foliage layer.
    #[must_use]
    pub fn has_growth(&self) -> bool {
        self.def.forest.is_some()
    }

    /// Resolve a cached site against this land's immutable template table.
    #[must_use]
    pub fn grown_template(&self, kind: usize, variant: usize) -> Option<&Template> {
        self.def.forest.as_ref()?.species.get(kind)?.get(variant)
    }

    /// Sites in a half-open chart rectangle in body metres. Axes and
    /// order match `trees_in`. Legacy land has no separate foliage.
    #[must_use]
    pub fn grown_trees_in(&self, face: Face, u: [i32; 2], v: [i32; 2]) -> Vec<GrownTree<'_>> {
        let Some(forest) = &self.def.forest else {
            return Vec::new();
        };
        let lattice = |x: i32| i64::from(x) + self.frame.offset();
        self.candidates(face, (u.map(lattice), v.map(lattice)), &|| false)
            .expect("an unconditional query cannot be cancelled")
            .iter()
            .map(|s| s.grow(forest, face, self.seed))
            .collect()
    }
}
