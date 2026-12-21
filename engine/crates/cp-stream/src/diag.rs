//! Diagnostics for tools and tests (STREAMING.md §3.5 `drawn`, `fading_families`; §8.5–§8.7)
//! and the selection-only budget forecast of gate A17.

use cp_core::coords::LodKey;
use cp_core::face::Face;
use cp_core::ids::GridId;
use cp_core::math::IVec3;
use cp_voxel::{NodeClass, VoxelSnapshot};

use crate::config::StreamConfig;
use crate::grid::GridDesc;
use crate::ids::FamilyId;
use crate::metric::{self, MetricCtx, NodeInput};
use crate::occlusion::Occluder;
use crate::octree::NONE;
use crate::sink::{Display, MeshBackend};
use crate::streamer::Streamer;
use crate::transition::FamilyKind;
use crate::view::{GridView, ViewDesc, ViewKind, ViewParams, box_in_frustum};
use crate::walls::Role;
use rustc_hash::{FxHashMap, FxHashSet};

/// A chunk held by the sink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawnChunk {
    /// The chunk.
    pub key: LodKey,
    /// What the sink shows.
    pub display: Display,
    /// True once the upload completed.
    pub resident: bool,
    /// Its class.
    pub class: Option<NodeClass>,
    /// Uploaded regular quads (0 for walls-only chunks).
    pub regular_quads: u32,
}

/// A family whose ramp runs.
#[derive(Clone, Debug, PartialEq)]
pub struct FamilyInfo {
    /// Its id.
    pub id: FamilyId,
    /// The grid.
    pub grid: GridId,
    /// The parent.
    pub parent: LodKey,
    /// Split or merge (as admitted; a reversed split ends like a merge).
    pub kind: FamilyKind,
    /// The current ramp level, 0..=16.
    pub level: u8,
    /// The parent and the children.
    pub members: Vec<LodKey>,
}

/// One established cut leaf with its last evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutLeaf {
    /// The chunk.
    pub key: LodKey,
    /// `e(N)` of the last evaluation.
    pub e: f64,
    /// `e` at the Primary eye without look-ahead and gains.
    pub e_eye: f64,
    /// True when a never-split rule holds.
    pub never_split: bool,
    /// Its class.
    pub class: Option<NodeClass>,
    /// True for void content (nothing to draw).
    pub void: bool,
    /// True while held by the sink.
    pub held: bool,
    /// True while the leaf belongs to a family (as a fading child or a preparing parent).
    pub in_family: bool,
    /// True while the core hides the leaf's box from the Primary eye (§7.4, at the eye itself):
    /// such a leaf is not seen and does not count as lagging (gate A4).
    pub hidden: bool,
    /// The solid face quadrants the wall rule reads for this leaf (`MeshSummary::solid_faces`
    /// of its last built mesh; every quadrant for an Opaque chunk; none before its first build).
    pub solid_faces: u32,
}

impl<B: MeshBackend> Streamer<B> {
    /// Every chunk of `grid` held by the sink, sorted by key.
    #[must_use]
    pub fn drawn(&self, grid: GridId) -> Vec<DrawnChunk> {
        let core = self.core();
        let Some(g) = core.grid_slot(grid) else {
            return Vec::new();
        };
        core.grids[g]
            .held_by_key
            .values()
            .map(|&n| core.tree.node(n))
            .map(|node| DrawnChunk {
                key: node.key,
                display: node.shown,
                resident: node.resident,
                class: node.class,
                regular_quads: node.summary().map_or(0, |s| s.regular_quads),
            })
            .collect()
    }

    /// Every family whose ramp runs, in the order they were opened.
    #[must_use]
    pub fn fading_families(&self) -> Vec<FamilyInfo> {
        let core = self.core();
        let clock = core.clock_ms;
        core.family_order
            .iter()
            .filter_map(|&f| {
                let family = core.family(f)?;
                let ramp = family.ramp?;
                let members = core
                    .members(f)
                    .iter()
                    .filter(|&&m| m != NONE)
                    .map(|&m| core.tree.node(m).key)
                    .collect();
                Some(FamilyInfo {
                    id: family.id,
                    grid: core.grid_id(usize::from(family.grid)),
                    parent: core.tree.node(family.parent).key,
                    kind: family.kind,
                    level: ramp.level(clock),
                    members,
                })
            })
            .collect()
    }

    /// The established cut leaves of `grid` (and fading children), sorted by key.
    #[must_use]
    pub fn cut(&self, grid: GridId) -> Vec<CutLeaf> {
        let core = self.core();
        let Some(g) = core.grid_slot(grid) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (n, node) in core.tree.nodes.iter().enumerate() {
            if !node.alive || usize::from(node.grid) != g || !node.in_cut {
                continue;
            }
            let role = core.role(n as u32, NONE);
            out.push(CutLeaf {
                key: node.key,
                e: node.e,
                e_eye: node.e_eye,
                never_split: node.never_split,
                class: node.class,
                void: node.is_void(),
                held: node.sink.is_some(),
                in_family: node.family != NONE || matches!(role, Role::Child(_)),
                hidden: core.hidden_at_eye(g, node.key),
                solid_faces: node.solid_faces(),
            });
        }
        out.sort_by_key(|leaf| leaf.key);
        out
    }

    /// Live nodes over all grids.
    #[must_use]
    pub fn node_count(&self) -> u32 {
        self.core().tree.live
    }
}

/// The result of [`forecast`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Forecast {
    /// Leaves of the desired cut.
    pub leaves: u32,
    /// Leaves that draw: class Mixed, plus Opaque leaves with a non-opaque neighbour leaf of
    /// another level (walls).
    pub drawn: u32,
    /// Of those, the ones meeting the Primary frustum.
    pub in_frustum: u32,
    /// Opaque leaves that draw only walls.
    pub dormant: u32,
    /// Drawn leaves per level.
    pub by_level: [u32; 21],
    /// Nodes evaluated.
    pub nodes: u32,
    /// The drawn leaves, in key order.
    pub keys: Vec<LodKey>,
}

impl Forecast {
    /// Last distinct shared pressure step for these grids. Start at zero
    /// and advance all grids together only when their sum exceeds admission.
    pub fn joint_steps<'a>(snapshots: impl ExactSizeIterator<Item = &'a VoxelSnapshot>) -> u8 {
        ViewParams::joint_steps(snapshots)
    }
}

/// Selection only (gate A17): the desired cut of one grid for the views. Where the snapshot's
/// quick queries do not decide, classes come from `classify` (asked for leaves only) and
/// subtree emptiness from `subtree_empty` (typically the real generator's). Applies the metric
/// of §7.2 (look-ahead, the silhouette band, the level-1 floor; no skylines), the never-split
/// rules of §7.3 (level 0, subtree-empty, inside the core, buried) and core occlusion. Opaque
/// leaves count as drawn when a non-opaque leaf of another level borders them (walls; every
/// face is assumed to have walls). Ignores caps, transitions and residency.
pub fn forecast(
    config: &StreamConfig,
    desc: &GridDesc,
    snapshot: &VoxelSnapshot,
    views: &[ViewDesc],
    grid_views: &[GridView],
    classify: &dyn Fn(LodKey) -> NodeClass,
    subtree_empty: &dyn Fn(LodKey) -> bool,
) -> Forecast {
    forecast_with_eyepiece(
        config,
        desc,
        snapshot,
        views,
        grid_views,
        classify,
        subtree_empty,
        None,
    )
}

/// Run the same independent selection walk as [`forecast`] with the optional
/// LICHT C10 detail demand. The target must match both the grid and the view.
#[allow(clippy::too_many_arguments)] // A17 inputs plus the live eyepiece target
pub fn forecast_with_eyepiece(
    config: &StreamConfig,
    desc: &GridDesc,
    snapshot: &VoxelSnapshot,
    views: &[ViewDesc],
    grid_views: &[GridView],
    classify: &dyn Fn(LodKey) -> NodeClass,
    subtree_empty: &dyn Fn(LodKey) -> bool,
    target: Option<(GridId, crate::ViewId)>,
) -> Forecast {
    forecast_with_pressure(
        config,
        desc,
        snapshot,
        views,
        grid_views,
        classify,
        subtree_empty,
        target,
        0,
    )
}

/// One grid of a multi-body land forecast at the same shared pressure
/// step as the other grids. Zero preserves the ordinary reference walk.
#[allow(clippy::too_many_arguments)]
pub fn forecast_with_pressure(
    config: &StreamConfig,
    desc: &GridDesc,
    snapshot: &VoxelSnapshot,
    views: &[ViewDesc],
    grid_views: &[GridView],
    classify: &dyn Fn(LodKey) -> NodeClass,
    subtree_empty: &dyn Fn(LodKey) -> bool,
    target: Option<(GridId, crate::ViewId)>,
    pressure: u8,
) -> Forecast {
    let params: Vec<ViewParams> = grid_views
        .iter()
        .filter(|v| v.draw)
        .filter_map(|v| {
            let d = views.iter().find(|d| d.id == v.view)?;
            let bias = cp_core::det::clamp(d.lod_bias, 1.0, 1.5);
            let ground_pressure = pressure > 1
                && desc
                    .cube
                    .as_ref()
                    .is_some_and(|c| c.altitude(v.eye) <= c.half_edge);
            let mut params = ViewParams::new(
                d,
                v,
                config,
                bias,
                desc.cube.as_ref(),
                &snapshot.base().identity().key,
                ground_pressure,
            );
            if let Some(cube) = &desc.cube {
                params.share_budget(
                    cube,
                    pressure,
                    views.iter().any(|v| v.kind != ViewKind::Primary),
                );
            }
            if target == Some((desc.grid, d.id)) {
                params.request_eyepiece_detail(config.tau_px);
            }
            Some(params)
        })
        .collect();
    let shape = snapshot.shape();
    let occluder = Occluder::new(shape.as_ref(), desc.roots.level, snapshot);
    let ctx = MetricCtx {
        views: &params,
        tau: config.tau_px,
        merge_factor: config.merge_factor(),
        silhouette_gain: config.silhouette_gain,
        skyline_gain: 1.0,
        cube: desc.cube.as_ref(),
        occluder: &occluder,
        occlusion_views: occluder.view_mask(&params, config.frustum_core_occlusion),
    };
    let primary = params.iter().find(|v| v.kind == ViewKind::Primary);
    let empty_below = |key: LodKey| snapshot.quick_subtree_empty(key) || subtree_empty(key);
    let class_of = |key: LodKey| snapshot.quick_class(key).unwrap_or_else(|| classify(key));
    // The "buried" rule of 7.3: opaque with six opaque same-level neighbours, no override in
    // the 27-neighbourhood, no eye within the box widened by 32 cells.
    let buried = |key: LodKey, class: NodeClass| {
        if class != NodeClass::Opaque {
            return false;
        }
        let neighbours_opaque = Face::ALL.iter().all(|face| {
            let k = LodKey::new(key.level, key.pos + face.normal());
            desc.roots.contains(k) && class_of(k) == NodeClass::Opaque
        });
        let edited = (-1..=1).any(|dz| {
            (-1..=1).any(|dy| {
                (-1..=1).any(|dx| {
                    let near = LodKey::new(key.level, key.pos + IVec3::new(dx, dy, dz));
                    snapshot.override_layer(near).is_some()
                })
            })
        });
        let widened = metric::bounds_of(key).expand(32.0 * metric::cell_m(key.level));
        let eye_near = params
            .iter()
            .any(|v| metric::distance_to_box(v.eye, &widened) <= 0.0);
        neighbours_opaque && !edited && !eye_near
    };
    let mut out = Forecast::default();
    let mut leaves: FxHashMap<LodKey, NodeClass> = FxHashMap::default();
    let mut interior: FxHashSet<LodKey> = FxHashSet::default();
    let mut stack: Vec<LodKey> = desc.roots.keys().collect();
    while let Some(key) = stack.pop() {
        out.nodes += 1;
        let empty = empty_below(key);
        let inside_core = shape.is_some_and(|s| {
            let b = key.aabb_voxels();
            !s.core.is_empty()
                && b.min.cmpge(s.core.min).all()
                && b.max.cmple(s.core.max).all()
                && !snapshot.edited_within(key)
        });
        let never = key.level == 0 || empty || inside_core;
        let wants = !never
            && !params.is_empty()
            && metric::evaluate(
                &ctx,
                NodeInput {
                    key,
                    split: false,
                    skyline: false,
                    occlusion_memo: None,
                },
            )
            .e > 1.0;
        let class = if empty {
            NodeClass::Empty
        } else {
            class_of(key)
        };
        if wants && !buried(key, class) {
            interior.insert(key);
            stack.extend(key.children());
        } else {
            leaves.insert(key, class);
        }
    }
    let mut sorted: Vec<(LodKey, NodeClass)> = leaves.iter().map(|(k, c)| (*k, *c)).collect();
    sorted.sort_by_key(|(key, _)| *key);
    for &(key, class) in &sorted {
        out.leaves += 1;
        let draws = match class {
            NodeClass::Empty => false,
            NodeClass::Mixed => true,
            NodeClass::Opaque => {
                // Walls towards a non-opaque leaf of another level across some face (5.3).
                let walls = Face::ALL
                    .iter()
                    .any(|&face| needs_wall(desc, &leaves, &interior, key, face));
                if walls {
                    out.dormant += 1;
                }
                walls
            }
        };
        if !draws {
            continue;
        }
        out.drawn += 1;
        out.keys.push(key);
        out.by_level[usize::from(key.level).min(20)] += 1;
        if primary.is_some_and(|v| {
            v.frustum
                .as_ref()
                .is_some_and(|f| box_in_frustum(f, v.eye, &metric::bounds_of(key)))
        }) {
            out.in_frustum += 1;
        }
    }
    out
}

/// True when the opaque leaf `key` needs its wall on `face`: some leaf of another level across
/// the face is not opaque (an ancestor of the neighbour, or a finer leaf on the shared face).
fn needs_wall(
    desc: &GridDesc,
    leaves: &FxHashMap<LodKey, NodeClass>,
    interior: &FxHashSet<LodKey>,
    key: LodKey,
    face: Face,
) -> bool {
    let k = LodKey::new(key.level, key.pos + face.normal());
    if !desc.roots.contains(k) || leaves.contains_key(&k) {
        return false;
    }
    for level in key.level + 1..=desc.roots.level {
        if let Some(a) = k.ancestor_at(level)
            && let Some(&class) = leaves.get(&a)
        {
            return class != NodeClass::Opaque;
        }
    }
    // Finer leaves on the shared face.
    let back = face.opposite();
    let axis = back.axis();
    let side = i32::from(!back.is_negative());
    let mut stack = vec![k];
    while let Some(y) = stack.pop() {
        if !interior.contains(&y) {
            continue;
        }
        for (octant, child) in y.children().into_iter().enumerate() {
            if LodKey::octant_offset(octant)[axis] != side {
                continue;
            }
            match leaves.get(&child) {
                Some(&class) if class != NodeClass::Opaque => return true,
                Some(_) => {}
                None => stack.push(child),
            }
        }
    }
    false
}
