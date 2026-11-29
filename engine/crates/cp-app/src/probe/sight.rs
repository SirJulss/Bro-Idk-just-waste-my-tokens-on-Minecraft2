//! What the line of sight of a hole pixel meets in the cut (a diagnosis of gate A1's holes
//! for the lead; the gate itself follows STREAMING.md §14 K3, see `crate::probe::holes`).
//!
//! An enclosed background pixel is a hole by K3 unless its line of sight passed through
//! cutout geometry, which the Overdraw view tells. This module tells what else the line of
//! sight meets: the ray through the pixel's centre is followed through the cut leaves of the
//! streamer (their cells as the mesher saw them, from the same snapshot) until it leaves the
//! cube's root box. It reports the first point where the ray meets matter:
//! - [`Sight::Solid`]: a cell of a *shown* chunk (held, resident, not hidden) that draws a
//!   surface towards the ray (a cube or fluid cell, or a cutout cell from level 2 on, where
//!   leaves are meshed into the opaque layer): the pixel should show it, so the hole is a crack
//!   in the drawn surface;
//! - [`Sight::Unsealed`]: matter of a cut leaf that is *not* shown (an Opaque leaf, or a
//!   Mixed or unclassified one whose cell there is not air): nothing is drawn where the ray
//!   enters matter, so the hole is a crack too, one of residency or of a missing wall (a
//!   buried leaf next to air that no shown chunk seals);
//! - [`Sight::Cutout`]: a cutout cell of level 0 or 1 (alpha-tested leaves);
//! - [`Sight::Clear`]: no matter at all: the sky shows through a gap between drawn cells, an
//!   opening of the geometry rather than a crack in it. It says whether the ray passed a leaf
//!   cell (a face neighbour of a cell it crossed: sky through or under crowns) or only other
//!   matter (an opening between terrain cells).
//!
//! While a family fades, its parent and its children are both shown and hold the same points;
//! a hole counts once when it is a hole in one of the images of the sixteen dither thresholds,
//! each of which shows one of them, so a point stops the ray only when the cells of both stop
//! it (a cutout cell of either makes it [`Sight::Cutout`]). The march walks the cells of the
//! finest chunk that holds the point from boundary to boundary ([`cell_exit`]), so it visits
//! every cell the ray passes through but those it crosses for less than [`CELL_EXIT_EPSILON`]
//! of their size; outside every cut leaf it steps a quarter metre, or a quarter of a pixel's
//! footprint.

use std::collections::{BTreeMap, BTreeSet};

use cp_core::block::{BlockFlags, RenderClass};
use cp_core::coords::LodKey;
use cp_core::ids::BlockStateId;
use cp_core::math::{DVec3, IVec3};
use cp_mesh::CUTOUT_MAX_LEVEL;
use cp_stream::FadeCmd;
use cp_voxel::{NodeClass, PADDED_VOLUME, padded_index};

use crate::json::Json;
use crate::scene::cube::CubeWorld;

/// The coarsest level the march looks for a chunk at.
const MAX_LEVEL: u8 = 10;
/// The farthest the march follows a ray (m).
pub const MAX_DISTANCE_M: f64 = 200_000.0;
/// Hole pixels a frame classifies at most (the first in row order).
pub const PIXELS_PER_FRAME: usize = 64;
/// Examples the report lists per sight.
pub const LISTED_EXAMPLES: usize = 12;

/// What a line of sight meets first (see the module documentation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sight {
    /// A cell of a shown chunk that draws a surface towards the ray, of the chunk at this
    /// level, after this distance (m, rounded).
    Solid {
        /// Level of the chunk.
        level: u8,
        /// Distance from the eye (m).
        distance_m: u32,
    },
    /// Matter of a cut leaf that is not shown, after this distance (m, rounded).
    Unsealed {
        /// The leaf.
        leaf: LodKey,
        /// Distance from the eye (m).
        distance_m: u32,
        /// True while the sink holds the leaf (it is loading, or hidden).
        held: bool,
        /// True for an Opaque leaf (every cell opaque, nothing to draw but walls).
        opaque: bool,
    },
    /// An alpha-tested cutout cell (level 0 or 1).
    Cutout,
    /// No matter until the ray leaves the root box.
    Clear {
        /// The ray passed a leaf cell (a face neighbour of a cell it crossed in a shown chunk).
        near_leaf: bool,
        /// What the ray passed under, if anything: the matter of the upper neighbour (along
        /// the up of the cube face the cell lies on) of a cell it crossed in a shown chunk.
        lid: Lid,
    },
}

/// What a clear line of sight passed under (see [`Sight::Clear`]): a sky pocket with a lid
/// is enclosed in space (under a crown, an overhang or an arch), one without is enclosed only
/// in the image (a notch whose sides lie at different depths).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Lid {
    /// It passed under no matter.
    #[default]
    None,
    /// It passed under a leaf cell.
    Leaf,
    /// It passed under other matter only.
    Other,
}

/// The upper face neighbour (in cells) of lattice point `point` on a cube whose centre lies at
/// lattice point `centre`: along the axis of the face the point lies on.
fn up_offset(point: DVec3, centre: f64) -> IVec3 {
    let body = point - DVec3::splat(centre);
    let axis = body.abs().max_position();
    let mut up = IVec3::ZERO;
    up[axis] = if body[axis] < 0.0 { -1 } else { 1 };
    up
}

/// What a cell is to a line of sight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Matter {
    /// Nothing is drawn for it.
    Air,
    /// A cutout (leaf) cell.
    Leaf,
    /// Anything else that is drawn: a cube, fluid or opaque cell.
    Surface,
}

/// The matter of block state `state` under the tables' render classes and flags.
fn matter(
    render: &[cp_core::block::BlockRender],
    flags: &[BlockFlags],
    state: BlockStateId,
) -> Matter {
    let class = render
        .get(state.index())
        .map_or(RenderClass::None, |r| r.class);
    let opaque = flags
        .get(state.index())
        .is_some_and(|f| f.contains(BlockFlags::OPAQUE));
    match class {
        RenderClass::Cutout => Matter::Leaf,
        RenderClass::Cube | RenderClass::Fluid => Matter::Surface,
        RenderClass::None | RenderClass::Model if opaque => Matter::Surface,
        RenderClass::None | RenderClass::Model => Matter::Air,
    }
}

/// One cut leaf as the march needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Leaf {
    class: Option<NodeClass>,
    held: bool,
}

/// The cut of a world and the cells the march reads, filled on demand.
pub struct SightCut<'a> {
    world: &'a CubeWorld,
    /// The chunks drawn now: held, resident and not hidden.
    shown: BTreeSet<LodKey>,
    /// Every established cut leaf (and fading child) of the grid.
    leaves: BTreeMap<LodKey, Leaf>,
    cells: BTreeMap<LodKey, Box<[BlockStateId]>>,
}

impl std::fmt::Debug for SightCut<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SightCut")
            .field("shown", &self.shown.len())
            .field("leaves", &self.leaves.len())
            .field("cells", &self.cells.len())
            .finish_non_exhaustive()
    }
}

impl<'a> SightCut<'a> {
    /// The cut `world`'s streamer shows now: every held chunk that is resident and not hidden,
    /// and every cut leaf.
    #[must_use]
    pub fn new(world: &'a CubeWorld) -> Self {
        let streamer = world.streamer();
        let shown = streamer
            .drawn(world.grid())
            .into_iter()
            .filter(|chunk| chunk.resident && chunk.display.fade != FadeCmd::Hidden)
            .map(|chunk| chunk.key)
            .collect();
        let leaves = streamer
            .cut(world.grid())
            .into_iter()
            .map(|leaf| {
                (
                    leaf.key,
                    Leaf {
                        class: leaf.class,
                        held: leaf.held,
                    },
                )
            })
            .collect();
        Self {
            world,
            shown,
            leaves,
            cells: BTreeMap::new(),
        }
    }

    /// The shown chunks that hold lattice voxel `voxel`, finest first: one, or the parent and
    /// a child of a fading family.
    fn chunks_at(&self, voxel: IVec3) -> Vec<LodKey> {
        (0..=MAX_LEVEL)
            .map(|level| LodKey::containing(level, voxel))
            .filter(|key| self.shown.contains(key))
            .collect()
    }

    /// The finest cut leaf that holds lattice voxel `voxel`, if any.
    fn leaf_at(&self, voxel: IVec3) -> Option<(LodKey, Leaf)> {
        (0..=MAX_LEVEL)
            .map(|level| LodKey::containing(level, voxel))
            .find_map(|key| self.leaves.get(&key).map(|&leaf| (key, leaf)))
    }

    /// The padded cells of `key`.
    fn padded(&mut self, key: LodKey) -> &[BlockStateId] {
        let world = self.world;
        self.cells.entry(key).or_insert_with(|| {
            let buffer = vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice();
            match world
                .snapshot()
                .try_sample_padded_with(key, &|| false, buffer)
            {
                Ok(padded) => padded.into_parts().1,
                Err(cancelled) => cancelled.cells,
            }
        })
    }

    /// The state of the cell of `key` that holds lattice voxel `voxel`, and of its face
    /// neighbour `offset` cells away along one axis (`offset` in `-1..=1`, the halo included).
    fn state(&mut self, key: LodKey, voxel: IVec3, offset: IVec3) -> BlockStateId {
        let local = ((voxel - key.origin_voxel()) >> i32::from(key.level))
            .clamp(IVec3::ZERO, IVec3::splat(31))
            + offset;
        let cells = self.padded(key);
        cells[padded_index(local.x, local.y, local.z)]
    }

    /// What the ray from body-frame point `eye` along the unit direction `direction` meets
    /// first (see the module documentation).
    pub fn trace(&mut self, eye: DVec3, direction: DVec3) -> Sight {
        self.march(eye, direction, None)
    }

    /// [`SightCut::trace`], and one line for every cell the ray crosses next to matter (a face
    /// neighbour that is not air) or in a chunk that is not shown: distance, lattice cell,
    /// chunks, and what the cell and its six neighbours are (`.` air, `L` leaf, `#` other
    /// matter; order +x −x +y −y +z −z). For a look at one hole pixel.
    pub fn trace_logged(&mut self, eye: DVec3, direction: DVec3) -> (Sight, Vec<String>) {
        let mut log = Vec::new();
        let sight = self.march(eye, direction, Some(&mut log));
        (sight, log)
    }

    fn march(&mut self, eye: DVec3, direction: DVec3, mut log: Option<&mut Vec<String>>) -> Sight {
        let o = f64::from(self.world.cube().grid_offset);
        let tables = self.world.streamer().tables();
        let (flags, render) = (tables.flags.clone(), tables.render.clone());
        // The root box in the body frame (lattice = body + o).
        let half = f64::from(32_768_i32);
        let root = cp_core::math::DAabb::new(DVec3::splat(-half - o), DVec3::splat(half - o));
        let Some(enter) = crate::probe::ray_box(eye, direction, &root) else {
            return Sight::Clear {
                near_leaf: false,
                lid: Lid::None,
            };
        };
        let neighbours = [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ];
        let mut near_leaf = false;
        let mut lid = Lid::None;
        let mut distance = enter;
        while distance < MAX_DISTANCE_M {
            let point = eye + direction * distance + DVec3::splat(o);
            if point.abs().max_element() > half {
                // The ray left the root box.
                return Sight::Clear { near_leaf, lid };
            }
            let voxel = point.floor().as_ivec3();
            let keys = self.chunks_at(voxel);
            let Some(&finest) = keys.first() else {
                // No shown chunk holds the point: the cut leaf there tells whether it is
                // matter (which nothing drawn seals) or air.
                let Some((leaf, info)) = self.leaf_at(voxel) else {
                    distance += (2.5e-4 * distance).max(0.25);
                    continue;
                };
                let unsealed = match info.class {
                    Some(NodeClass::Empty) => false,
                    Some(NodeClass::Opaque) => true,
                    Some(NodeClass::Mixed) | None => {
                        let state = self.state(leaf, voxel, IVec3::ZERO);
                        matter(&render, &flags, state) != Matter::Air
                    }
                };
                if let Some(log) = log.as_deref_mut()
                    && info.class != Some(NodeClass::Empty)
                {
                    log.push(format!(
                        "{distance:.2} m cell {voxel} in unshown leaf L{} {} ({:?}, held {}): {}",
                        leaf.level,
                        leaf.pos,
                        info.class,
                        info.held,
                        if unsealed { "matter" } else { "air" }
                    ));
                }
                if unsealed {
                    return Sight::Unsealed {
                        leaf,
                        distance_m: distance.round() as u32,
                        held: info.held,
                        opaque: info.class == Some(NodeClass::Opaque),
                    };
                }
                distance += cell_exit(point, direction, leaf.cell_size());
                continue;
            };
            let (mut stops, mut cutout) = (true, false);
            for &key in &keys {
                let state = self.state(key, voxel, IVec3::ZERO);
                match matter(&render, &flags, state) {
                    Matter::Leaf if key.level <= CUTOUT_MAX_LEVEL => cutout = true,
                    Matter::Leaf | Matter::Surface => {}
                    Matter::Air => stops = false,
                }
            }
            if let Some(log) = log.as_deref_mut() {
                let mut cells = String::new();
                let mut near = stops;
                for &key in &keys {
                    let symbol = |state| match matter(&render, &flags, state) {
                        Matter::Air => '.',
                        Matter::Leaf => 'L',
                        Matter::Surface => '#',
                    };
                    cells.push_str(&format!(" L{} {}: ", key.level, key.pos));
                    cells.push(symbol(self.state(key, voxel, IVec3::ZERO)));
                    cells.push(' ');
                    for offset in neighbours {
                        let neighbour = symbol(self.state(key, voxel, offset));
                        near |= neighbour != '.';
                        cells.push(neighbour);
                    }
                }
                if near {
                    log.push(format!(
                        "{distance:.2} m cell {}{cells}",
                        (voxel - finest.origin_voxel()) >> i32::from(finest.level)
                    ));
                }
            }
            if stops {
                return if cutout {
                    Sight::Cutout
                } else {
                    Sight::Solid {
                        level: finest.level,
                        distance_m: distance.round() as u32,
                    }
                };
            }
            if !near_leaf {
                near_leaf = neighbours.iter().any(|&offset| {
                    let state = self.state(finest, voxel, offset);
                    matter(&render, &flags, state) == Matter::Leaf
                });
            }
            if lid != Lid::Leaf {
                let above = self.state(finest, voxel, up_offset(point, o));
                match matter(&render, &flags, above) {
                    Matter::Leaf => lid = Lid::Leaf,
                    Matter::Surface => lid = Lid::Other,
                    Matter::Air => {}
                }
            }
            distance += cell_exit(point, direction, finest.cell_size());
        }
        Sight::Clear { near_leaf, lid }
    }
}

/// The distance (m) along the unit `direction` from lattice point `point` to just past the
/// boundary of its cell of edge `cell` (m): the step of an exact cell walk, so that the march
/// visits every cell of that size the ray passes through. The step goes [`CELL_EXIT_EPSILON`]
/// of a cell past the boundary, so a cell the ray crosses for less than that is skipped.
#[must_use]
pub fn cell_exit(point: DVec3, direction: DVec3, cell: i32) -> f64 {
    let size = f64::from(cell.max(1));
    let mut exit = f64::INFINITY;
    for axis in 0..3 {
        let d = direction[axis];
        if d.abs() < 1e-12 {
            continue;
        }
        let p = point[axis];
        let base = (p / size).floor() * size;
        let boundary = if d > 0.0 { base + size } else { base };
        exit = exit.min((boundary - p) / d);
    }
    exit.max(0.0) + CELL_EXIT_EPSILON * size
}

/// How far past a cell boundary the walk of [`cell_exit`] steps, as a share of the cell.
pub const CELL_EXIT_EPSILON: f64 = 1.0e-4;

/// One listed example: route frame, pixel and the sight.
type Example = (u32, (u32, u32), Sight);

/// The sights of the hole pixels of a run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SightCounts {
    /// Hole pixels traced.
    pub traced: u64,
    /// Of those, the line of sight meets a drawn surface first.
    pub solid: u64,
    /// ... matter of a cut leaf that is not shown.
    pub unsealed: u64,
    /// ... an alpha-tested cutout cell.
    pub cutout: u64,
    /// ... nothing.
    pub clear: u64,
    /// Of the clear ones, those that passed a leaf cell.
    pub clear_near_leaf: u64,
    /// Of the clear ones, those that passed under a leaf cell ([`Lid::Leaf`]).
    pub clear_under_leaf: u64,
    /// ... under other matter only ([`Lid::Other`]).
    pub clear_under_other: u64,
    /// The first examples of each sight but the cutout one.
    pub examples: Vec<Example>,
}

impl SightCounts {
    /// Adds the sight of hole pixel `(x, y)` of route frame `frame`.
    pub fn add(&mut self, frame: u32, pixel: (u32, u32), sight: Sight) {
        self.traced += 1;
        let listed = |examples: &[Example], same: fn(&Sight) -> bool| {
            examples.iter().filter(|(_, _, s)| same(s)).count() < LISTED_EXAMPLES
        };
        let list = match sight {
            Sight::Solid { .. } => {
                self.solid += 1;
                listed(&self.examples, |s| matches!(s, Sight::Solid { .. }))
            }
            Sight::Unsealed { .. } => {
                self.unsealed += 1;
                listed(&self.examples, |s| matches!(s, Sight::Unsealed { .. }))
            }
            Sight::Cutout => {
                self.cutout += 1;
                false
            }
            Sight::Clear { near_leaf, lid } => {
                self.clear += 1;
                self.clear_near_leaf += u64::from(near_leaf);
                self.clear_under_leaf += u64::from(lid == Lid::Leaf);
                self.clear_under_other += u64::from(lid == Lid::Other);
                listed(&self.examples, |s| matches!(s, Sight::Clear { .. }))
            }
        };
        if list {
            self.examples.push((frame, pixel, sight));
        }
    }

    /// The report entry.
    #[must_use]
    pub fn json(&self) -> Json {
        let examples = |kind: fn(&Sight) -> bool| {
            self.examples
                .iter()
                .filter(|(_, _, sight)| kind(sight))
                .map(|&(frame, (x, y), sight)| {
                    let entry = Json::object()
                        .with("frame", frame)
                        .with("pixel", vec![Json::from(x), Json::from(y)]);
                    match sight {
                        Sight::Solid { level, distance_m } => {
                            entry.with("level", level).with("distance_m", distance_m)
                        }
                        Sight::Unsealed {
                            leaf,
                            distance_m,
                            held,
                            opaque,
                        } => entry
                            .with("level", leaf.level)
                            .with(
                                "leaf",
                                vec![
                                    Json::from(leaf.pos.x),
                                    Json::from(leaf.pos.y),
                                    Json::from(leaf.pos.z),
                                ],
                            )
                            .with("distance_m", distance_m)
                            .with("held", held)
                            .with("opaque", opaque),
                        Sight::Clear { near_leaf, lid } => entry.with("near_leaf", near_leaf).with(
                            "lid",
                            match lid {
                                Lid::None => "none",
                                Lid::Leaf => "leaf",
                                Lid::Other => "other",
                            },
                        ),
                        Sight::Cutout => entry,
                    }
                })
                .collect::<Vec<_>>()
        };
        Json::object()
            .with(
                "method",
                "the ray through the centre of each hole pixel (at most 64 a checked frame) \
                 followed through the cut, cell by cell of the finest chunk at each point, \
                 until it leaves the root box: solid = a cube, fluid or level >= 2 leaf cell \
                 of a shown chunk first (the pixel should show it: a crack in a drawn \
                 surface), unsealed = matter of a cut leaf that is not shown (an Opaque leaf, \
                 or a cell that is not air of a Mixed one: nothing seals it, a crack of \
                 residency or walls), cutout = a level 0-1 leaf cell first, clear = no matter \
                 (the sky through a gap); of the clear ones, clear_near_leaf = the ray passed \
                 a leaf cell (a face neighbour of a cell it crossed), clear_under_leaf = it \
                 passed under a leaf cell (the upper neighbour, along the up of the cube \
                 face, of a cell it crossed: sky under or through crowns), clear_under_other \
                 = under other matter only (an overhang or arch), clear_no_lid = under no \
                 matter (a notch whose sides lie at different depths, enclosed only in the \
                 image); a diagnosis, the gate counts every hole",
            )
            .with("traced", self.traced)
            .with("solid", self.solid)
            .with("unsealed", self.unsealed)
            .with("cutout", self.cutout)
            .with("clear", self.clear)
            .with("clear_near_leaf", self.clear_near_leaf)
            .with("clear_other", self.clear - self.clear_near_leaf)
            .with("clear_under_leaf", self.clear_under_leaf)
            .with("clear_under_other", self.clear_under_other)
            .with(
                "clear_no_lid",
                self.clear - self.clear_under_leaf - self.clear_under_other,
            )
            .with(
                "solid_examples",
                examples(|s| matches!(s, Sight::Solid { .. })),
            )
            .with(
                "unsealed_examples",
                examples(|s| matches!(s, Sight::Unsealed { .. })),
            )
            .with(
                "clear_examples",
                examples(|s| matches!(s, Sight::Clear { .. })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sight_counts_keep_their_examples() {
        let mut counts = SightCounts::default();
        counts.add(
            30,
            (5, 6),
            Sight::Solid {
                level: 3,
                distance_m: 812,
            },
        );
        counts.add(
            30,
            (7, 6),
            Sight::Clear {
                near_leaf: true,
                lid: Lid::Leaf,
            },
        );
        counts.add(
            60,
            (8, 6),
            Sight::Clear {
                near_leaf: false,
                lid: Lid::None,
            },
        );
        counts.add(60, (1, 1), Sight::Cutout);
        counts.add(
            90,
            (2, 3),
            Sight::Unsealed {
                leaf: LodKey::new(4, IVec3::new(41, 21, 40)),
                distance_m: 9_000,
                held: false,
                opaque: true,
            },
        );
        assert_eq!(
            (
                counts.traced,
                counts.solid,
                counts.unsealed,
                counts.cutout,
                counts.clear,
                counts.clear_near_leaf
            ),
            (5, 1, 1, 1, 2, 1)
        );
        let json = counts.json();
        assert_eq!(
            json.at("solid_examples.0.level").and_then(Json::as_i64),
            Some(3)
        );
        assert_eq!(
            json.at("unsealed_examples.0.leaf.0").and_then(Json::as_i64),
            Some(41)
        );
        assert_eq!(json.at("clear").and_then(Json::as_i64), Some(2));
        assert_eq!(json.at("clear_other").and_then(Json::as_i64), Some(1));
        assert_eq!(json.at("clear_under_leaf").and_then(Json::as_i64), Some(1));
        assert_eq!(json.at("clear_no_lid").and_then(Json::as_i64), Some(1));
        assert_eq!(
            json.at("clear_examples")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(2)
        );
        assert_eq!(
            json.at("clear_examples.0.lid").and_then(Json::as_str),
            Some("leaf")
        );
    }

    #[test]
    fn up_is_the_axis_of_the_face_a_point_lies_on() {
        let centre = 21_845.0;
        let on = |x: f64, y: f64, z: f64| up_offset(DVec3::new(x, y, z) + centre, centre);
        assert_eq!(on(10.0, -50.0, 21_000.0), IVec3::Z);
        assert_eq!(on(-21_000.0, 3.0, 9.0), IVec3::NEG_X);
        assert_eq!(on(0.0, -30_000.0, 29_000.0), IVec3::NEG_Y);
    }

    #[test]
    fn the_cell_walk_steps_just_past_the_next_boundary() {
        // Along +x from 0.25 into a 1 m cell: 0.75 to its boundary.
        let step = cell_exit(DVec3::new(0.25, 0.5, 0.5), DVec3::X, 1);
        assert!((step - (0.75 + CELL_EXIT_EPSILON)).abs() < 1e-12, "{step}");
        // Diagonally in a 32 m cell: the nearer boundary (y at 32, 30 m away along y).
        let direction = DVec3::new(1.0, 2.0, 0.0).normalize();
        let step = cell_exit(DVec3::new(1.0, 2.0, 5.0), direction, 32);
        let expected = 30.0 / direction.y + CELL_EXIT_EPSILON * 32.0;
        assert!((step - expected).abs() < 1e-9, "{step} {expected}");
        // Negative directions, from a point on a boundary: just past it.
        let step = cell_exit(DVec3::new(64.0, 3.0, 3.0), DVec3::NEG_X, 32);
        assert!((step - CELL_EXIT_EPSILON * 32.0).abs() < 1e-12, "{step}");
        // Every step leaves the cell: a walk visits each cell once along the ray.
        let mut point = DVec3::new(0.3, 0.6, 0.9);
        let direction = DVec3::new(0.3, -0.5, 0.8).normalize();
        let mut visited = Vec::new();
        for _ in 0..12 {
            let cell = point.floor().as_ivec3();
            assert!(!visited.contains(&cell), "{cell} twice");
            visited.push(cell);
            point += direction * cell_exit(point, direction, 1);
        }
    }

    #[test]
    fn examples_stop_at_the_listed_count() {
        let mut counts = SightCounts::default();
        for n in 0..(2 * LISTED_EXAMPLES as u32) {
            counts.add(
                n,
                (0, 0),
                Sight::Clear {
                    near_leaf: false,
                    lid: Lid::Other,
                },
            );
            counts.add(
                n,
                (1, 0),
                Sight::Solid {
                    level: 5,
                    distance_m: 9_000,
                },
            );
        }
        assert_eq!(counts.examples.len(), 2 * LISTED_EXAMPLES);
        assert_eq!(counts.clear, 2 * LISTED_EXAMPLES as u64);
    }
}
