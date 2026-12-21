//! Reusable Heimat tree templates in a trunk-local frame.
//!
//! Horizontal offsets are measured from the centre of the root column, y from the
//! base of the root voxel. The soil surface is at `buried` metres. Only `blocks`
//! enter a voxel fill. Render and shadow lists refer to those same cells by
//! index, even across a chunk boundary.

mod birch;
mod wood;

use crate::WorldgenError;
use cp_core::{
    det,
    hash::{Rng, hash_combine, hash_ivec3, hash_str},
    math::{DVec3, IVec3},
};
use serde::Deserialize;
use std::f64::consts::TAU;

/// Size strata per species. Only the choice of stratum and pose varies by site.
pub const VARIANTS: usize = 20;

/// Envelope used for sampling the attraction points.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Crown {
    /// Low spreading arms.
    Dome,
    /// Whorls on a single leader.
    Spire,
    /// Narrow upright oval.
    Oval,
    /// Flatter flowering canopy.
    Fan,
    /// Low shoots around a single root.
    Mound,
}

/// Parameters of the skeleton and the terminal leaf masses. Lengths in metres.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Habit {
    pub(crate) crown: Crown,
    pub(crate) height: [f64; 2],
    pub(crate) radius: f64,
    pub(crate) fork: f64,
    pub(crate) diameter: [u32; 2],
    pub(crate) angle_deg: f64,
    pub(crate) gnarl: f64,
    pub(crate) points: u32,
    pub(crate) influence: f64,
    pub(crate) kill: f64,
    pub(crate) lump: f64,
    pub(crate) aspect: f64,
    pub(crate) leaves_per_m2: f64,
}

/// One irregular leaf mass or a whole needle whorl, with the seed of its shell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lump {
    /// Local centre in metres.
    pub centre: DVec3,
    /// Semi-axes in metres.
    pub radii: DVec3,
    /// Index of the last supporting log.
    pub support: usize,
    /// Independent stream per shoot.
    pub seed: u64,
    /// Number of individual leaves at full detail.
    pub leaves: u32,
    /// True for the terminal spray above the spruce trunk.
    pub leader: bool,
}

/// A reusable tree. No per-leaf positions are stored.
#[derive(Debug, PartialEq)]
pub struct Template {
    /// Number of root layers below the soil surface.
    pub buried: i32,
    /// Unique metre cells relative to the root voxel, in growth order.
    pub blocks: Box<[IVec3]>,
    /// One core per shoot tip or per whorl on a conifer.
    pub lumps: Box<[Lump]>,
}

impl Template {
    /// Connectivity after editing. A leaf mass survives iff its support
    /// does. The predicate receives local cells, including those outside the
    /// requesting chunk. An unedited template needs no traversal.
    pub fn connected(&self, present: impl Fn(IVec3) -> bool) -> Vec<bool> {
        wood::connected(&self.blocks, present)
    }
}

/// Horizontal reflection and quarter-turn about the root column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pose(u8);

impl Pose {
    /// Site choices depend on the root, never the chunk that requested it.
    pub fn at(seed: u64, root: IVec3) -> (usize, Self) {
        let mut rng = Rng::new(hash_ivec3(seed, root), hash_str("tree.pose"));
        (
            rng.range_u32(0, VARIANTS as u32) as usize,
            Self(rng.range_u32(0, 8) as u8),
        )
    }

    /// Same signed permutation for cells, centres and normals.
    pub fn point(self, mut p: DVec3) -> DVec3 {
        if self.0 & 4 != 0 {
            p.x = -p.x;
        }
        for _ in 0..(self.0 & 3) {
            p = DVec3::new(-p.z, p.y, p.x);
        }
        p
    }

    /// Block offset. All template cell coordinates are exact in f64.
    pub fn cell(self, p: IVec3) -> IVec3 {
        self.point(p.as_dvec3()).as_ivec3()
    }
}

#[derive(Clone, Copy)]
struct Node {
    pos: DVec3,
    parent: usize,
    pipes: u32,
}

impl Node {
    fn new(pos: DVec3, parent: usize) -> Self {
        Self {
            pos,
            parent,
            pipes: 0,
        }
    }
}

// One unit vote per reachable point. A shoot born this round must wait for
// the next one to compete. Strict comparison breaks ties in growth order.
fn attract(nodes: &[Node], points: &mut Vec<DVec3>, influence: f64, kill: f64) -> Vec<DVec3> {
    let mut votes = vec![DVec3::ZERO; nodes.len()];
    points.retain(|&point| {
        let mut best = influence * influence;
        let mut winner = None;
        for (i, shoot) in nodes.iter().enumerate() {
            let d2 = point.distance_squared(shoot.pos);
            if d2 <= kill * kill {
                return false;
            }
            if d2 < best {
                best = d2;
                winner = Some(i);
            }
        }
        if let Some(i) = winner {
            votes[i] += (point - nodes[i].pos) / best.sqrt();
        }
        true
    });
    votes
}

// Each tip feeds one pipe. Parent indices precede child indices, so a single
// reverse pass gives the cross section and identifies all terminal nodes.
fn count_pipes(nodes: &mut [Node]) -> Vec<usize> {
    let mut tips = Vec::new();
    for i in (0..nodes.len()).rev() {
        if nodes[i].pipes == 0 {
            tips.push(i);
            nodes[i].pipes = 1;
        }
        if i > 0 {
            nodes[nodes[i].parent].pipes += nodes[i].pipes;
        }
    }
    tips
}

fn radial(angle: f64) -> DVec3 {
    let (s, c) = det::sin_cos(angle);
    DVec3::new(c, 0., s)
}

impl Habit {
    /// Grow the entire library at load time. The key is stable across changes
    /// to the order in which the species appear in the land file.
    pub fn grow(&self, key: &str) -> Result<[Template; VARIANTS], WorldgenError> {
        let [lo, hi] = self.height;
        if !(1.5..=34.).contains(&lo)
            || !(lo..=34.).contains(&hi)
            || !(0.5..=10.).contains(&self.radius)
            || !(0.5..lo).contains(&self.fork)
            || (self.crown == Crown::Spire && lo - self.fork < 2.2)
            || (self.crown == Crown::Dome && (self.fork < 3. || lo - self.fork < 6.))
            || !(1..=3).contains(&self.diameter[0])
            || !(self.diameter[0]..=3).contains(&self.diameter[1])
            || !(0.0..=100.).contains(&self.angle_deg)
            || !(0.0..=0.5).contains(&self.gnarl)
            || !(8..=180).contains(&self.points)
            || !(0.2..=2.5).contains(&self.kill)
            || !(self.kill..=12.).contains(&self.influence)
            || !(0.2..=3.).contains(&self.lump)
            || !(0.35..=1.6).contains(&self.aspect)
            || !(1.0..=50.).contains(&self.leaves_per_m2)
        {
            return Err(WorldgenError::InvalidConfig(format!(
                "invalid tree habit for {key}"
            )));
        }
        Ok(std::array::from_fn(|i| {
            let size = i as f64 / (VARIANTS - 1) as f64;
            self.template(hash_combine(hash_str(key), i as u64), size)
        }))
    }

    fn template(&self, seed: u64, size: f64) -> Template {
        // Keep the spreading roots level with the meadow. All dimensions in
        // the habit, including the first fork, are measured above the soil.
        let oak = self.crown == Crown::Dome;
        let buried = i32::from(oak);
        let height = self.height[0] + size * (self.height[1] - self.height[0]) + f64::from(buried);
        let radius = self.radius * (0.73 + 0.27 * size);
        let lump = self.lump * (0.83 + 0.17 * size);
        if self.crown == Crown::Spire {
            return Self::whorls(seed, height, radius, self.fork, self.leaves_per_m2);
        }
        let mut frame = Rng::new(seed, hash_str("tree.arms"));
        let fork = buried as usize + self.fork.floor() as usize + frame.range_u32(0, 3) as usize;
        let ceiling = (height - lump * self.aspect - 0.5).round() as usize;
        let leader = match self.crown {
            Crown::Dome => fork + 2,
            Crown::Oval => ceiling,
            _ => self.fork.floor() as usize,
        };
        let mut rng = Rng::new(seed, hash_str("tree.attraction"));
        let mut points = Vec::with_capacity(self.points as usize);
        let phase = rng.f64() * TAU;
        let n = (f64::from(self.points) * (0.65 + 0.35 * size)) as u32;
        for i in 0..n {
            let t = (f64::from(i) + rng.f64()) / f64::from(n);
            let angle = phase + 2.399963 * f64::from(i) + rng.range_f64(-0.4, 0.4);
            let top = height - lump * self.aspect;
            let oval = (4.0 * t * (1.0 - t)).sqrt();
            let (bottom, profile) = match self.crown {
                Crown::Dome => {
                    // Drooping skirts and windows alternate around the bole.
                    let wave = det::sin(3. * angle + phase);
                    (
                        fork as f64 + 2.1 + 1.65 * wave,
                        0.62 + 0.58 * oval - 0.41 * t,
                    )
                }
                Crown::Fan => (
                    self.fork + (top - self.fork) * 0.31,
                    0.64 + 0.4 * oval - 0.22 * t,
                ),
                _ => (self.fork + (top - self.fork) * 0.14, 0.2 + 0.8 * oval),
            };
            let y = bottom + t * (top - bottom);
            points.push(
                radial(angle) * radius * profile * rng.range_f64(0.16, 1.).sqrt() + DVec3::Y * y,
            );
        }
        if self.crown == Crown::Oval {
            return self.birch(seed, size, height, radius, leader, points);
        }
        let mut nodes = vec![Node::new(DVec3::Y * 0.5, 0)];
        for i in 1..=leader {
            nodes.push(Node::new(DVec3::Y * (0.5 + i as f64), i - 1));
        }

        // Give the primary arms a head start. Let only buds at or beyond
        // their first fork compete, leaving a clear window around the bole.
        let first = nodes.len();
        if oak {
            self.scaffold(&mut nodes, &mut frame, radius, fork, phase);
            let mut last = leader;
            for y in leader + 1..=ceiling {
                nodes.push(Node::new(DVec3::Y * (y as f64 + 0.5), last));
                last = nodes.len() - 1;
            }
        } else {
            // A bush only has room for a fork about the root cell.
            let mound = self.crown == Crown::Mound;
            let buds = if mound { 3 } else { 4 };
            let turn = (4. * phase / TAU) as usize;
            let step = det::sin(self.angle_deg * TAU / 360.);
            for i in 0..buds {
                let dir = horizontal(turn + i);
                let distance = if mound {
                    1.
                } else {
                    (radius * step * 0.49).round()
                };
                let p = nodes[leader].pos + dir * distance;
                nodes.push(Node::new(p, leader));
            }
        }
        let top = ceiling.max(leader) as f64 + 0.5;
        self.branch(&mut nodes, &mut points, seed, first, top);
        let tips = count_pipes(&mut nodes);
        let diameter = self.diameter[usize::from(size >= 0.5)];
        let (mut blocks, supports) = wood::raster(&nodes, if oak { 1 } else { diameter }, leader);
        if oak {
            wood::buttress(&mut blocks, fork, seed);
        }
        let mut rng = Rng::new(seed, hash_str("tree.lumps"));
        let lumps = tips
            .into_iter()
            .map(|i| {
                let centre = blocks[supports[i]].as_dvec3() + 0.5 * DVec3::Y;
                let r = lump * rng.range_f64(if oak { 0.72 } else { 0.61 }, 1.16);
                let mut radii = DVec3::new(
                    r,
                    r * self.aspect * rng.range_f64(0.78, 1.11),
                    r * rng.range_f64(0.81, 1.15),
                );
                if oak {
                    radii.x = det::min(radii.x, 2.50);
                    radii.z = det::min(radii.z, 2.50);
                    radii.y = det::min(radii.y, height - centre.y);
                    if centre.y == top {
                        radii.y = height - centre.y;
                    }
                }
                let area =
                    2. * TAU * (radii.x * radii.y + radii.x * radii.z + radii.y * radii.z) / 3.;
                Lump {
                    centre,
                    radii,
                    support: supports[i],
                    seed: hash_combine(seed, i as u64),
                    leaves: (area * self.leaves_per_m2).ceil() as u32,
                    leader: false,
                }
            })
            .collect();
        Template {
            buried,
            blocks: blocks.into(),
            lumps,
        }
    }

    // Only the bottom third needs horizontal wood. The higher tiers attach
    // directly to the leader. A full tier shares one flat shadow caster.
    fn whorls(seed: u64, height: f64, radius: f64, fork: f64, density: f64) -> Template {
        let mut rng = Rng::new(seed, hash_str("tree.whorls"));
        let top = height - 0.5;
        let mut blocks: Vec<_> = (0..=top.floor() as i32).map(|i| IVec3::Y * i).collect();
        let span = top - fork;
        let count = (span / 1.20).round() as u32;
        let step = span / f64::from(count);
        let spread = det::min(step - 0.81, 1.59 - step);
        let width = rng.range_f64(0.84, 1.08);
        let mut gap = rng.range_u32(1, 4);
        let mut lumps = Vec::new();
        let phase = rng.range_u32(0, 4) as usize;
        for i in 0..=count {
            // Move the middle tier of each pair. The two gaps still sum to
            // two steps. Keep horizontal arms on distinct courses of logs.
            let mut y = fork + step * f64::from(i);
            if i == count {
                y = top;
            } else if i % 2 == 1 {
                let shift = spread
                    * if i == 1 {
                        -0.93
                    } else {
                        rng.range_f64(-1., 1.)
                    };
                for dy in [shift, -shift] {
                    if (y + dy).floor() > (y - step).floor()
                        && (y + dy).floor() < (y + step).floor()
                    {
                        y += dy;
                        break;
                    }
                }
            }
            let t = (y - fork) / span;
            // Occasional recessed whorls leave light between longer sprays.
            let reach = if i == gap {
                gap += rng.range_u32(3, 7);
                rng.range_f64(0.39, 0.59)
            } else {
                rng.range_f64(0.81, 1.09)
            };
            let r = 0.17 + (1. - t) * (radius - 0.17) * width * reach;
            let depth = 0.5 - 0.09 * (1. - t);
            let support = y.floor() as usize;
            if i * 3 < count {
                let arms = rng.range_u32(2, 5) as usize;
                for &arm in &[0, 2, 1, 3][..arms] {
                    let dir = horizontal(phase + i as usize + arm).as_ivec3();
                    // A recessed tier can expose its last log, but should
                    // never leave a whole long arm sticking out of the skirt.
                    let reach = (rng.range_u32(1, 4) as i32).min((r as i32).max(1));
                    for k in 1..=reach {
                        blocks.push(blocks[support] + k * dir);
                    }
                }
            }
            // Even the shortest shoot wraps a metre-wide log. Count the
            // full spray surface so the tip retains a fringe at middle range.
            let fan = if i == count { 2.1 } else { 1.12 + 0.89 * r };
            lumps.push(Lump {
                centre: DVec3::Y * y,
                radii: DVec3::new(r, depth, r),
                support,
                seed: hash_combine(seed, i as u64),
                leaves: (TAU * fan * (fan + depth) * density).ceil() as u32,
                leader: i == count,
            });
        }
        Template {
            buried: 0,
            blocks: blocks.into(),
            lumps: lumps.into(),
        }
    }

    // Stagger the forks over three metres. A lateral run, a knee and
    // another run leave room below the crown for a climber.
    fn scaffold(&self, nodes: &mut Vec<Node>, rng: &mut Rng, radius: f64, fork: usize, phase: f64) {
        let n = rng.range_u32(3, 6) as usize;
        for i in 0..n {
            let start = fork + 2 * i / (n - 1);
            let angle = phase + TAU * i as f64 / n as f64 + rng.range_f64(-0.20, 0.20);
            let reach = radius * rng.range_f64(0.46, 0.65);
            let axis = radial(angle);
            let dir = if axis.x.abs() > axis.z.abs() {
                DVec3::X * axis.x.signum()
            } else {
                DVec3::Z * axis.z.signum()
            };
            let run = rng.range_u32(1, 4);
            // Give the first bough a low, level reach before its elbow.
            let knee = nodes[start].pos + dir * if i == 0 { 3. } else { f64::from(run) };
            nodes.push(Node::new(knee, start));
            let lift = det::cos(self.angle_deg * TAU / 360.) * reach;
            let elbow =
                knee + DVec3::Y * det::clamp((lift * rng.range_f64(0.39, 1.42)).round(), 1., 2.);
            nodes.push(Node::new(elbow, nodes.len() - 1));
            let tip = (axis * reach).round() + DVec3::Y * elbow.y;
            if tip != elbow {
                nodes.push(Node::new(tip, nodes.len() - 1));
            }
        }
    }

    fn branch(
        &self,
        nodes: &mut Vec<Node>,
        points: &mut Vec<DVec3>,
        seed: u64,
        first: usize,
        top: f64,
    ) {
        let mut rng = Rng::new(seed, hash_str("tree.gnarl"));
        let oak = self.crown == Crown::Dome;
        let mut children = vec![0u8; nodes.len()];
        let mut occupied = wood::occupied(nodes);
        for n in nodes.iter().skip(1) {
            children[n.parent] += 1;
        }
        // One new log per winning bud and round. The nearest accessible
        // cardinal direction wins. Two generations of forks suffice before
        // a finer shoot would have to be narrower than a block.

        let rounds = match self.crown {
            Crown::Mound => 1,
            Crown::Fan => 5,
            _ => 6,
        };
        for _ in 0..rounds {
            let votes = attract(&nodes[first..], points, self.influence, self.kill);
            let before = nodes.len();
            for (j, vote) in votes.into_iter().enumerate() {
                let i = first + j;
                if vote.length_squared() < 1e-8
                    || children[i] >= 2
                    || (children[i] > 0 && !can_fork(nodes, &children, first, i))
                {
                    continue;
                }
                let node = nodes[i];
                if oak && node.pos.y == top {
                    continue;
                }
                let previous = (node.pos - nodes[node.parent].pos).normalize_or_zero();
                let noise = radial(rng.f64() * TAU) + DVec3::Y * rng.range_f64(-0.8, 0.8);
                let direction = vote.normalize() + previous * 0.22 + noise * self.gnarl;
                let mut best = 0.20;
                let mut next = None;
                for axis in [
                    DVec3::X,
                    -DVec3::X,
                    DVec3::Y,
                    -DVec3::Y,
                    DVec3::Z,
                    -DVec3::Z,
                ] {
                    let score = direction.dot(axis);
                    let pos = node.pos + axis;
                    if score <= best
                        || pos.y > top
                        || pos.y < self.fork
                        || (oak && pos.y < 5.5)
                        || pos.x.abs() > 9.
                        || pos.z.abs() > 9.
                    {
                        continue;
                    }
                    // Don't grow back through a neighbouring arm.
                    let cell = pos.floor().as_ivec3();
                    if occupied.iter().any(|&p| {
                        p != node.pos.floor().as_ivec3() && (cell - p).length_squared() <= 1
                    }) {
                        continue;
                    }
                    best = score;
                    next = Some(pos);
                }
                if let Some(pos) = next {
                    children[i] += 1;
                    children.push(0);
                    occupied.push(pos.floor().as_ivec3());
                    nodes.push(Node::new(pos, i));
                }
            }
            if before == nodes.len() || points.is_empty() {
                break;
            }
        }
    }
}

// A late side branch turns an existing joint into a fork. Both routes
// through the joint must still have at most two forks on their primary arm.
fn can_fork(nodes: &[Node], children: &[u8], first: usize, joint: usize) -> bool {
    let mut above = 0;
    let mut parent = nodes[joint].parent;
    while parent >= first {
        above += usize::from(children[parent] > 1);
        parent = nodes[parent].parent;
    }
    if above >= 2 {
        return false;
    }
    for i in joint + 1..nodes.len() {
        if children[i] < 2 {
            continue;
        }
        let mut p = i;
        let mut total = above;
        while p > joint {
            total += usize::from(children[p] > 1);
            p = nodes[p].parent;
        }
        if p == joint && total >= 2 {
            return false;
        }
    }
    true
}

fn horizontal(turn: usize) -> DVec3 {
    [DVec3::X, DVec3::Z, -DVec3::X, -DVec3::Z][turn % 4]
}

#[cfg(test)]
mod tests;
