//! Selection (STREAMING.md §7.3, §7.5, §7.7 frame side): the incremental walk, the never-split
//! rules, admission under the hard caps, forced merges, pressure levers, the wanted set and the
//! in-frustum count.

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::face::Face;
use cp_core::math::{DAabb, IVec3};
use cp_voxel::NodeClass;
use rustc_hash::FxHashMap;

use crate::metric::{self, Eval, MetricCtx, NodeInput};
use crate::octree::{Content, NONE, Odometer};
use crate::seam::{BuildKind, BuildRequest, Produce};
use crate::sink::{FADE_LEVELS, FadeRamp, SinkCapacity, WallBits};
use crate::stats::LimitCause;
use crate::streamer::Core;
use crate::transition::FamilyKind;
use crate::view::{ViewKind, box_in_frustum};
use crate::walls::Role;

/// Margin of the "buried" rule: an eye within the box widened by this many cells of its level
/// keeps a node splittable (§7.3).
const BURIED_EYE_CELLS: f64 = 32.0;
/// Children of admitted splits whose `e` exceeds this get their families prefetched (§7.7).
const PREFETCH_E: f64 = 0.7;
/// Nothing is published while the sink holds more pending upload bytes (§7.7).
const BACKPRESSURE_BYTES: u64 = 16 << 20;
/// Pressure levers: refusals for this long before the first step, ms.
const LEVER_DELAY_MS: u32 = 1000;
/// One lever step per this many ms.
const LEVER_STEP_MS: u32 = 500;
/// Below 70 % of both caps for this long before relaxing, ms.
const LEVER_RELAX_MS: u32 = 2000;
/// Refusals at most this far apart belong to one episode (the lever delay runs on), ms.
const LEVER_GAP_MS: u32 = 500;
/// The skyline and silhouette levers are not relaxed for this long after the last refusal, ms.
const LEVER_CALM_MS: u32 = 15_000;
/// The levers step without the delay while the fuller admission limit is at least this full
/// (see [`Core::levers`]).
const LEVER_EARLY_FILL: f64 = 0.95;
/// The highest lever step an early step reaches: skyline off, silhouette off and three bias
/// steps (1.158).
const LEVER_EARLY_MAX: u8 = 5;
/// An early step needs the fill to have risen by this much since the last step.
const LEVER_RISE: f64 = 0.01;
/// The levers jump (see [`Core::levers`]) once the in-frustum count is this many times its
/// admission limit while splits are refused.
const LEVER_JUMP_OVER: f64 = 1.02;
/// The bias steps an early step reaches are not relaxed for this long after the last refusal or
/// early step condition, ms.
const LEVER_BIAS_CALM_MS: u32 = 8_000;
/// Highest lever step: skyline off, silhouette off, then the pressure bias × 1.05 per step up
/// to 1.5.
const LEVER_MAX: u8 = 11;
/// Share of the in-frustum cap kept free by ramp starts, reversals and forced merges, as
/// `cap / FRUSTUM_MARGIN` (5 %): for the chunks that motion carries into the frustum (I7).
const FRUSTUM_MARGIN: u32 = 20;

/// Turn probes: every frame counts the drawn chunks in the Primary frustum turned by one of
/// these rotations about the camera's own axes (yaw in steps of 30°, pitch by ±30°, ±60° and
/// ±90°), so each is refreshed every 17 frames (0.28 s). Primary views refine in every
/// direction (I2), so a turn of the camera changes the in-frustum count without any change of
/// the cut: over the `+X/+Y/+Z` corner the `edge` route pitches by 90° in 0.8 s and the count
/// went from 30 to 1,313, far above the 25 % of the resident chunks that §7.5 assumes (A).
/// The pressure levers read the largest probe ([`Core::turn_in_frustum`]) and so act before
/// the turn instead of four seconds after it (gate A2).
pub(crate) const TURN_PROBES: usize = 17;

/// Axis (in view space: `+X` right, `+Y` up) and angle (radians) of turn probe `slot`.
fn turn_probe(slot: usize) -> (cp_core::math::DVec3, f64) {
    const STEP: f64 = core::f64::consts::PI / 6.0;
    if slot < 11 {
        (cp_core::math::DVec3::Y, STEP * (slot + 1) as f64)
    } else {
        let k = slot - 11;
        let steps = (k / 2 + 1) as f64;
        let sign = if k.is_multiple_of(2) { -1.0 } else { 1.0 };
        (cp_core::math::DVec3::X, sign * STEP * steps)
    }
}

/// Added to the priority of a forced-merge candidate next to a chunk of a waiting edit group,
/// so that it is merged only after every candidate away from the groups (priorities are
/// errors times weights, far below this).
const NEAR_GROUP_PENALTY: f64 = 1.0e12;

/// The in-frustum count up to which ramps start and above which forced merges run: 95 % of
/// `max_in_frustum` (§7.5 sets 100 %; the in-frustum count changes with motion alone, and a
/// merge shows its parent and walls before its children leave, so the hard cap of I7 needs
/// the margin).
#[must_use]
pub(crate) fn frustum_start_limit(max_in_frustum: u32) -> u32 {
    max_in_frustum - max_in_frustum / FRUSTUM_MARGIN
}

/// State of the incremental walk (§7.5).
#[derive(Clone, Debug, Default)]
pub(crate) struct Walk {
    /// Where an interrupted walk resumes: grid slot and the next node's key.
    pub cursor: Option<(u16, LodKey)>,
    /// True when the last walk step reached the end of a lap during which no full walk was
    /// requested: every node was evaluated after the latest full-walk request.
    pub complete: bool,
    /// A full walk was requested.
    pub full: bool,
    /// A full walk was requested while a lap was under way. The lap continues in its order
    /// (§7.5: an interrupted walk resumes in the same order), so the nodes it passed before the
    /// request are due again; reaching the end of this lap starts the next one at once instead of
    /// completing the walk.
    pub lap_dirty: bool,
    /// A walk check is due (every 64th frame of Deterministic mode and validated runs); it runs
    /// at the first complete walk from then on.
    pub check_due: bool,
}

/// The first publication of a prefetch family request (§3.8: a request's `publish_frame` is
/// the frame its identity and revisions were first published).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Prefetch {
    /// The children's revisions the request names.
    pub revisions: [u64; 8],
    /// The frame it was first published with them.
    pub frame: u64,
    /// The last frame it was published.
    pub seen: u64,
}

/// The pressure levers (§7.5).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Pressure {
    pub level: u8,
    /// Largest land bias ratio that the next step down would undo.
    pub land_release: f64,
    pub refused_since: Option<u32>,
    pub relaxed_since: Option<u32>,
    /// Frame clock of the last frame with a refused split.
    pub last_refused_ms: Option<u32>,
    /// Frame clock of the last frame with a refused split or an early step condition.
    pub last_pressure_ms: Option<u32>,
    /// The pressure bias when the in-frustum count was last at most [`LEVER_JUMP_OVER`] times
    /// its admission limit (0 before the first frame: no jump).
    pub jump_base: f64,
    /// The fill at the last lever step up, 0 once the fill fell below the early threshold.
    pub step_fill: f64,
    pub last_step_ms: u32,
}

impl Pressure {
    /// Skyline gain enabled.
    pub(crate) fn skyline_on(self) -> bool {
        self.level < 1
    }

    /// Silhouette gain enabled.
    pub(crate) fn silhouette_on(self) -> bool {
        self.level < 2
    }

    /// The pressure bias.
    pub(crate) fn bias(self) -> f64 {
        if self.level <= 2 {
            1.0
        } else {
            det::min(det::powi(1.05, i32::from(self.level - 2)), 1.5)
        }
    }
}

/// The Primary's cut from before a telescope opened ([`crate::Streamer::set_primary_aside`]).
///
/// The telescope's demand works the pressure levers, and without the skyline and silhouette
/// gains the undisplayed Primary merges nodes it would otherwise hold by hysteresis
/// (`1 / 1.15 ≤ e ≤ 1`). The gains return, those nodes do not: a leaf splits only above 1, and
/// a leaf wins the skyline flag by a narrower rule than a split node keeps it. The eye then
/// gets a coarser cut than the one it left, at the same place and the same bias. So for a while
/// after the telescope closes, a node that was split when it opened keeps the merge threshold,
/// and its skyline flag until a skyline pass can judge it as a split node again. The levers go
/// back to the eye's own step at once: the demand that raised them is gone.
#[derive(Clone, Debug, Default)]
pub(crate) struct Aside {
    /// The telescope is displayed. Nothing of the running selection changes until it closes.
    open: bool,
    /// The eye's lever step when it opened.
    level: u8,
    /// Frame clock of its closing.
    closed_ms: u32,
    /// The split nodes of the cut it found, by grid slot, each with its skyline flag.
    split: FxHashMap<(u16, LodKey), bool>,
}

/// How long after the closing the nodes of [`Aside`] keep the merge threshold, ms. It covers
/// levers that the return itself raises, until they relax.
const ASIDE_MS: u32 = 20_000;

/// A split candidate of this frame.
struct Candidate {
    n: u32,
    p: f64,
    grid: u16,
    key: LodKey,
}

impl<M: Clone + Send + 'static> Core<M> {
    /// Ancestors use the same coordinate system as their descendant. Always
    /// take the clock from the target node, including group and helper updates.
    pub(crate) fn make_due(&mut self, n: u32) {
        let odo = self.grid_clock(n);
        self.tree.make_due(n, odo);
    }

    /// Makes `n` due after its class was learned, whatever taught it: a build, an edit group or
    /// the memory cache.
    ///
    /// A chunk that turned out Opaque may complete the opaque shell of a neighbour (the buried
    /// rule, §7.3), which is evaluated again only when it is due: a neighbour that stood still
    /// kept its "not buried" for ever, and the full walk of the walk check, which looks the shell
    /// up anew, disagreed (§7.5, gate A16). Level 0 never splits, buried or not.
    pub(crate) fn class_learned(&mut self, n: u32) {
        self.make_due(n);
        let node = self.tree.node(n);
        if !node.is_opaque() || node.key.level == 0 {
            return;
        }
        let (g, key) = (usize::from(node.grid), node.key);
        for face in Face::ALL {
            let near = LodKey::new(key.level, key.pos + face.normal());
            if let Some(m) = self.find(g, near) {
                let other = self.tree.node(m);
                if other.is_opaque() && !other.opaque_shell {
                    self.make_due(m);
                }
            }
        }
    }

    fn grid_clock(&self, n: u32) -> Odometer {
        self.grids[usize::from(self.tree.node(n).grid)].odo
    }

    // ---------------------------------------------------------------------------------------
    // Metric context
    // ---------------------------------------------------------------------------------------

    /// The metric context of grid slot `g`.
    pub(crate) fn ctx(&self, g: usize) -> MetricCtx<'_> {
        let grid = &self.grids[g];
        MetricCtx {
            views: &grid.views,
            tau: self.config.tau_px,
            merge_factor: self.config.merge_factor(),
            silhouette_gain: if self.pressure.silhouette_on() {
                self.config.silhouette_gain
            } else {
                1.0
            },
            skyline_gain: if self.pressure.skyline_on() {
                self.config.skyline_gain
            } else {
                1.0
            },
            cube: grid.desc.cube.as_ref(),
            occluder: &grid.occluder,
            occlusion_views: grid
                .occluder
                .view_mask(&grid.views, self.config.frustum_core_occlusion),
        }
    }

    /// Evaluates node `n` now (`memo`: the walk check's occlusion memo) without storing it;
    /// also returns the never-split flag.
    pub(crate) fn eval_node(&self, n: u32, memo: Option<u32>) -> (Eval, bool) {
        self.eval_node_with(n, memo, None)
    }

    /// [`Self::eval_node`] with the node's opaque shell already looked up (`shell`).
    fn eval_node_with(&self, n: u32, memo: Option<u32>, shell: Option<bool>) -> (Eval, bool) {
        let node = self.tree.node(n);
        let g = usize::from(node.grid);
        let (never, never_slack) = self.never_split(n, shell);
        if self.grids[g].views.is_empty() {
            return (
                Eval {
                    e: 0.0,
                    e_eye: 0.0,
                    slack: f64::INFINITY,
                    occluded: 0,
                    band: false,
                },
                never,
            );
        }
        let ctx = self.ctx(g);
        let aside = self.aside(n);
        let mut eval = metric::evaluate(
            &ctx,
            NodeInput {
                key: node.key,
                split: self.target_split(n) || aside.is_some(),
                skyline: node.skyline || aside == Some(true),
                occlusion_memo: memo,
            },
        );
        if never {
            eval.e = 0.0;
            eval.e_eye = 0.0;
            eval.slack = never_slack;
            eval.occluded = 0;
            eval.band = false;
        } else {
            // The eye may leave a buried node's margin before it reaches a LOD threshold.
            eval.slack = det::min(eval.slack, never_slack);
        }
        (eval, never)
    }

    /// Evaluates node `n` and stores the result (one walk visit).
    pub(crate) fn evaluate(&mut self, n: u32) {
        // The opaque shell is remembered once it is seen (see `Node::opaque_shell`); an Opaque
        // node only.
        let node = self.tree.node(n);
        let mut shell = node.opaque_shell;
        if !shell
            && node.class == Some(NodeClass::Opaque)
            && node.key.level > 0
            && !node.subtree_empty
            && !self.shell_blocked(n)
        {
            // The six lookups cost as much as the rest of the evaluation; a neighbour whose
            // node knows it is not Opaque is remembered and asked alone next time.
            let (found, blocker) = self.opaque_shell_or_blocker(n);
            shell = found;
            let node = self.tree.node_mut(n);
            node.opaque_shell = found;
            node.shell_block = blocker;
        }
        let (eval, never) = self.eval_node_with(n, None, Some(shell));
        let odo = self.grid_clock(n);
        let clock = self.clock_ms;
        let drawn_leaf = self.is_drawn_leaf(n);
        // The refine latency (gate A4) runs while the leaf can be seen too coarse.
        let hidden = drawn_leaf && eval.e_eye > 1.0 && {
            let node = self.tree.node(n);
            self.hidden_at_eye(usize::from(node.grid), node.key)
        };
        let node = self.tree.node_mut(n);
        node.e = eval.e;
        node.e_eye = eval.e_eye;
        node.occluded = eval.occluded;
        node.band = eval.band;
        node.never_split = never;
        node.next_check = odo.at(node.key.level) + eval.slack;
        if drawn_leaf && eval.e_eye > 1.0 && !hidden {
            node.lag_since_ms.get_or_insert(clock);
        } else if node.family == NONE {
            node.lag_since_ms = None;
        }
        // Admission looks only at nodes that wish a change (instead of scanning the tree).
        if !self.tree.node(n).wishing && self.wants_change(n) {
            self.tree.node_mut(n).wishing = true;
            self.wishes.push(n);
        }
    }

    /// True when the core hides the box of `key` from the Primary eye of grid slot `g` now
    /// (§7.4 at the current eye, without the occlusion look-ahead): such a leaf is not seen
    /// and does not lag.
    pub(crate) fn hidden_at_eye(&self, g: usize, key: LodKey) -> bool {
        if key.level < 2 {
            return false;
        }
        let grid = &self.grids[g];
        grid.views
            .iter()
            .find(|v| v.kind == ViewKind::Primary)
            .is_some_and(|v| grid.occluder.occludes(v.eye, &metric::bounds_of(key)))
    }

    /// True for a drawn non-void leaf whose refinement the refine latency of gate A4 times: held,
    /// with regular quads, an established cut leaf (also while its own split prepares) or a
    /// fading child.
    pub(crate) fn is_drawn_leaf(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        node.sink.is_some()
            && node.is_meshed()
            && matches!(self.role(n, NONE), Role::Leaf | Role::Child(_))
    }

    /// `e_eye` of node `n` at the current Primary eye (0 for never-split nodes and grids without
    /// a drawing Primary view): the value the walk stores, without waiting for the walk.
    pub(crate) fn fresh_e_eye(&self, n: u32) -> f64 {
        let node = self.tree.node(n);
        if node.never_split {
            return 0.0;
        }
        self.grids[usize::from(node.grid)]
            .views
            .iter()
            .find(|v| v.kind == ViewKind::Primary)
            .map_or(0.0, |view| {
                metric::e_at_eye(view, node.key, self.config.tau_px)
            })
    }

    /// The never-split rules of §7.3 (occlusion is part of the metric): `(never, slack)`.
    ///
    /// `shell`: whether the node's six same-level neighbours are Opaque, if the caller looked
    /// it up already.
    pub(crate) fn never_split(&self, n: u32, shell: Option<bool>) -> (bool, f64) {
        let node = self.tree.node(n);
        let key = node.key;
        if key.level == 0 || node.subtree_empty {
            return (true, f64::INFINITY);
        }
        let grid = &self.grids[usize::from(node.grid)];
        let snapshot = &grid.snapshot;
        if let Some(shape) = grid.shape {
            let b = key.aabb_voxels();
            let inside = !shape.core.is_empty()
                && b.min.cmpge(shape.core.min).all()
                && b.max.cmple(shape.core.max).all();
            if inside && !snapshot.edited_within(key) {
                return (true, f64::INFINITY);
            }
        }
        if node.class != Some(NodeClass::Opaque) {
            return (false, f64::INFINITY);
        }
        // Buried: all six same-level neighbours opaque, no override nearby, no eye close.
        if !node.opaque_shell && !shell.unwrap_or_else(|| self.opaque_shell(n)) {
            return (false, f64::INFINITY);
        }
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let near = LodKey::new(key.level, key.pos + IVec3::new(dx, dy, dz));
                    if snapshot.override_layer(near).is_some() {
                        return (false, f64::INFINITY);
                    }
                }
            }
        }
        let margin = BURIED_EYE_CELLS * metric::cell_m(key.level);
        let widened = metric::bounds_of(key).expand(margin);
        let mut slack = f64::INFINITY;
        for view in &grid.views {
            let d = metric::distance_to_box(view.eye, &widened);
            if d <= 0.0 {
                // This eye keeps the node eligible until it can cross a face of
                // the widened box. Recheck at that distance, also on the way out.
                let to_min = (view.eye - widened.min).min_element();
                let to_max = (widened.max - view.eye).min_element();
                return (false, det::min(to_min, to_max));
            }
            slack = det::min(slack, d);
        }
        (true, slack)
    }

    /// True while the neighbour that node `n` remembers as not Opaque ([`Node::shell_block`])
    /// still says so: its node is alive, is a face neighbour of `n` and knows a class other
    /// than Opaque. [`Self::opaque_shell`] is false then.
    fn shell_blocked(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        if node.shell_block == NONE {
            return false;
        }
        let blocker = self.tree.node(node.shell_block);
        blocker.alive
            && blocker.grid == node.grid
            && blocker.key.level == node.key.level
            && (blocker.key.pos - node.key.pos).abs().element_sum() == 1
            && blocker.class.is_some()
            && !blocker.is_opaque()
    }

    /// [`Self::opaque_shell`], and when it is false because a neighbour's node knows a class
    /// other than Opaque (and the neighbour's quick class is not Opaque), that node; [`NONE`]
    /// otherwise.
    fn opaque_shell_or_blocker(&self, n: u32) -> (bool, u32) {
        let node = self.tree.node(n);
        let key = node.key;
        let g = usize::from(node.grid);
        let grid = &self.grids[g];
        for face in Face::ALL {
            let neighbour = LodKey::new(key.level, key.pos + face.normal());
            if !grid.desc.roots.contains(neighbour) {
                return (false, NONE);
            }
            if grid.snapshot.quick_class(neighbour) == Some(NodeClass::Opaque) {
                continue;
            }
            match self.find(g, neighbour) {
                Some(m) if self.tree.node(m).is_opaque() => {}
                Some(m) if self.tree.node(m).class.is_some() => return (false, m),
                _ => return (false, NONE),
            }
        }
        (true, NONE)
    }

    /// True when all six same-level neighbours of node `n` are known Opaque now (from their
    /// quick class or their nodes).
    fn opaque_shell(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        let key = node.key;
        let grid = &self.grids[usize::from(node.grid)];
        Face::ALL.iter().all(|face| {
            let neighbour = LodKey::new(key.level, key.pos + face.normal());
            grid.desc.roots.contains(neighbour)
                && (grid.snapshot.quick_class(neighbour) == Some(NodeClass::Opaque)
                    || self
                        .find(usize::from(node.grid), neighbour)
                        .is_some_and(|m| self.tree.node(m).is_opaque()))
        })
    }

    // ---------------------------------------------------------------------------------------
    // The incremental walk (§7.5)
    // ---------------------------------------------------------------------------------------

    /// Marks every node due (a full walk). A walk under way keeps its cursor.
    pub(crate) fn mark_all_due(&mut self) {
        for (node, subtree_next) in self.tree.nodes.iter_mut().zip(&mut self.tree.subtree_next) {
            if node.alive {
                let at = self.grids[usize::from(node.grid)].odo.at(node.key.level);
                node.next_check = at;
                *subtree_next = at;
            }
        }
    }

    /// Step 4: visits at most `max_visits` nodes whose subtree is due, resuming where the last
    /// walk stopped (§7.5).
    ///
    /// A full-walk request marks every node due but keeps the cursor: the lap under way goes on
    /// in its order, and the nodes it passed before the request are evaluated by the next lap,
    /// which starts as soon as this one ends (in the same frame while the budget lasts). A
    /// request does not restart the walk at the first root, so requests that come more often
    /// than a lap takes cannot starve the end of the order. The walk is complete when a lap
    /// without a request reaches the end.
    pub(crate) fn walk_step(&mut self) {
        self.expire_aside();
        if self.walk.full {
            self.walk.full = false;
            self.mark_all_due();
            if self.walk.cursor.is_some() {
                self.walk.lap_dirty = true;
            }
        }
        let mut budget = self.config.max_visits;
        self.walk.complete = false;
        loop {
            let start = self.walk.cursor.take();
            match self.walk_from(start, &mut budget) {
                Err(next) => {
                    self.walk.cursor = Some(next);
                    break;
                }
                Ok(()) if self.walk.lap_dirty => {
                    // The nodes before the point of the request are due: the next lap, now.
                    self.walk.lap_dirty = false;
                }
                Ok(()) => {
                    self.walk.complete = true;
                    break;
                }
            }
        }
        self.report.visits = self.config.max_visits - budget;
        self.report.walk_complete = self.walk.complete;
    }

    /// One pass from `start` (the first root without one) to the end of the walk order: grids
    /// by slot, roots in index order, depth-first in child order. `Err(cursor)` when the budget
    /// ran out before the node `cursor` names.
    fn walk_from(
        &mut self,
        start: Option<(u16, LodKey)>,
        budget: &mut u32,
    ) -> Result<(), (u16, LodKey)> {
        let first_grid = start.map_or(0, |(g, _)| usize::from(g));
        for g in first_grid..self.grids.len() {
            let resume = start
                .filter(|(sg, _)| usize::from(*sg) == g)
                .map(|(_, k)| k);
            let first_root = resume
                .and_then(|k| k.ancestor_at(self.grids[g].desc.roots.level))
                .and_then(|r| self.grids[g].desc.roots.index_of(r.pos))
                .unwrap_or(0);
            for r in first_root..self.grids[g].roots.len() {
                let root = self.grids[g].roots[r];
                if root == NONE {
                    continue;
                }
                let resume_here = resume.filter(|k| {
                    k.ancestor_at(self.grids[g].desc.roots.level) == Some(self.tree.node(root).key)
                });
                self.dfs(root, resume_here, budget)
                    .map_err(|next| (g as u16, next))?;
            }
        }
        Ok(())
    }

    /// Depth-first walk of one root's subtree; `Err(key)` = interrupted, `key` is next.
    fn dfs(&mut self, root: u32, resume: Option<LodKey>, budget: &mut u32) -> Result<(), LodKey> {
        /// Stack state "not evaluated yet".
        const START: u8 = u8::MAX;
        let odo = self.grid_clock(root);
        let mut stack = core::mem::take(&mut self.walk_stack);
        stack.clear();
        match resume {
            Some(target) if target.level < self.tree.node(root).key.level => {
                // Rebuild the path; its ancestors were evaluated before the interruption.
                let mut x = root;
                loop {
                    let level = self.tree.node(x).key.level;
                    if level == target.level {
                        stack.push((x, START));
                        break;
                    }
                    let first = self.tree.node(x).children;
                    let Some(next) = target.ancestor_at(level - 1) else {
                        stack.push((x, 8));
                        break;
                    };
                    if first == NONE {
                        stack.push((x, 8));
                        break;
                    }
                    let octant = next.octant();
                    stack.push((x, octant as u8 + 1));
                    x = first + octant as u32;
                }
            }
            _ => {
                let node = self.tree.node(root);
                if self.tree.subtree_next[root as usize] > odo.at(node.key.level) {
                    self.walk_stack = stack;
                    return Ok(());
                }
                stack.push((root, START));
            }
        }
        while let Some(&(n, state)) = stack.last() {
            let top = stack.len() - 1;
            if state == START {
                let node = self.tree.node(n);
                if node.next_check <= odo.at(node.key.level) {
                    if *budget == 0 {
                        let key = node.key;
                        self.walk_stack = stack;
                        return Err(key);
                    }
                    *budget -= 1;
                    self.evaluate(n);
                }
                stack[top].1 = 0;
                continue;
            }
            let node = self.tree.node(n);
            let first = node.children;
            let level = node.key.level;
            if state < 8 && first != NONE {
                let c = first + u32::from(state);
                stack[top].1 = state + 1;
                // A child lies one level below its parent.
                if self.tree.subtree_next[c as usize] <= odo.at(level - 1) {
                    if *budget == 0 {
                        let key = self.tree.node(c).key;
                        self.walk_stack = stack;
                        return Err(key);
                    }
                    *budget -= 1;
                    stack.push((c, START));
                }
                continue;
            }
            stack.pop();
            let mut low = node.next_check;
            if first != NONE {
                // The children's bounds count against the odometer of their level, which runs
                // `2^L(child) · drift` behind the parent's (see `Tree::subtree_next`).
                let lift = metric::cell_m(level - 1) * odo.drift;
                for bound in &self.tree.subtree_next[first as usize..first as usize + 8] {
                    low = det::min(low, bound + lift);
                }
            }
            self.tree.subtree_next[n as usize] = low;
        }
        self.walk_stack = stack;
        Ok(())
    }

    // ---------------------------------------------------------------------------------------
    // Decisions
    // ---------------------------------------------------------------------------------------

    /// True when node `n` wants to move away from the state it is evaluated for: a leaf (or a
    /// family moving to the leaf state) wants to split, a split node wants to merge.
    pub(crate) fn wants_change(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        if self.target_split(n) {
            node.e * self.config.merge_factor() < 1.0
        } else {
            !node.never_split && self.splits_at(n, node.e)
        }
    }

    /// True when the error `e` splits the leaf `n`: above 1, or not yet below the merge
    /// threshold for a node the eye had split before the telescope opened ([`Aside`]).
    pub(crate) fn splits_at(&self, n: u32, e: f64) -> bool {
        e > 1.0 || self.aside(n).is_some() && e * self.config.merge_factor() >= 1.0
    }

    /// The skyline flag `n` had when the telescope opened, if the eye had split it then, the
    /// telescope is closed again and the levers leave room for it.
    fn aside(&self, n: u32) -> Option<bool> {
        if self.aside.open || self.aside.split.is_empty() || self.pressure.level > 0 {
            return None;
        }
        let node = self.tree.node(n);
        self.aside.split.get(&(node.grid, node.key)).copied()
    }

    /// The nodes of grid slot `g` that are split again and take their skyline flag back, in key
    /// order. From now on the skyline passes judge them like any split skyline node.
    pub(crate) fn skylines_back(&mut self, g: usize) -> Vec<u32> {
        if self.aside.open || self.aside.split.is_empty() || self.pressure.level > 0 {
            return Vec::new();
        }
        let mut back: Vec<(LodKey, u32)> = self
            .aside
            .split
            .iter()
            .filter(|&(&(slot, _), &skyline)| skyline && usize::from(slot) == g)
            .filter_map(|(&(_, key), _)| Some((key, self.find(g, key)?)))
            .filter(|&(_, n)| self.tree.node(n).split)
            .collect();
        back.sort_unstable();
        for (key, _) in &back {
            self.aside.split.insert((g as u16, *key), false);
        }
        back.into_iter().map(|(_, n)| n).collect()
    }

    /// Sets the Primary aside for a telescope, or takes it up again.
    pub(crate) fn set_aside(&mut self, open: bool) {
        if self.aside.open == open {
            return;
        }
        self.aside.open = open;
        if open {
            // Opened again while the last cut is still remembered: the ordinary threshold
            // applies to its nodes at once, and a resting eye would never reach them.
            self.aside_due();
            self.aside.level = self.pressure.level;
            for n in 0..self.tree.nodes.len() as u32 {
                let node = self.tree.node(n);
                if node.alive && self.target_split(n) {
                    let (key, skyline) = ((node.grid, node.key), node.skyline);
                    *self.aside.split.entry(key).or_default() |= skyline;
                }
            }
        } else {
            self.aside.closed_ms = self.clock_ms;
            if self.pressure.level > self.aside.level {
                self.pressure = Pressure {
                    level: self.aside.level,
                    last_step_ms: self.clock_ms,
                    ..Pressure::default()
                };
                self.walk.full = true;
            }
            self.aside_due();
        }
    }

    /// The split threshold of the remembered nodes changes: their slack is void.
    fn aside_due(&mut self) {
        let split = core::mem::take(&mut self.aside.split);
        for &(g, key) in split.keys() {
            if let Some(n) = self.find(usize::from(g), key) {
                self.make_due(n);
            }
        }
        self.aside.split = split;
    }

    /// Forgets the cut from before the telescope once the eye had time to take it up.
    fn expire_aside(&mut self) {
        if !self.aside.open
            && !self.aside.split.is_empty()
            && self.clock_ms.wrapping_sub(self.aside.closed_ms) >= ASIDE_MS
        {
            self.aside_due();
            self.aside.split = FxHashMap::default();
        }
    }

    /// A node the eye itself merges without pressure has left the hysteresis band: from now
    /// on the ordinary split threshold applies to it, or a resting edge of the band flickers.
    pub(crate) fn forget_aside(&mut self, n: u32) {
        if !self.aside.open && self.pressure.level == 0 && !self.aside.split.is_empty() {
            let node = self.tree.node(n);
            self.aside.split.remove(&(node.grid, node.key));
        }
    }

    /// Step 5: bootstrap descent, cancellations, admission and forced merges.
    pub(crate) fn admit(&mut self, capacity: SinkCapacity, produce: &mut dyn Produce<M>) {
        self.bootstrap_descent();
        self.cancel_stale_families();
        // Merges free budget: every wanted merge is admitted (its parent adds one chunk).
        let mut merges = Vec::new();
        let mut splits = Vec::new();
        self.candidates(&mut merges, &mut splits);
        for n in merges {
            self.admit_merge(n, false, produce);
        }
        let (mut resident, mut in_frustum) = self.projected();
        let fill = self.config.select_fill;
        let max_resident = f64::from(self.config.max_resident) * fill;
        let max_frustum = f64::from(self.config.max_in_frustum) * fill;
        self.pool_total = self
            .pool_total
            .max(capacity.pool_free_quads + self.held_quads);
        let sink_ok = capacity.items_free >= 1024
            && (self.pool_total == 0
                || capacity.pool_free_quads as f64 >= 0.1 * self.pool_total as f64);
        let mut cands: Vec<Candidate> = splits
            .into_iter()
            .map(|n| {
                let node = self.tree.node(n);
                let g = usize::from(node.grid);
                let (p, _, _) = metric::priority(&self.ctx(g), node.key, node.skyline);
                Candidate {
                    n,
                    p,
                    grid: node.grid,
                    key: node.key,
                }
            })
            .collect();
        cands.sort_by(|a, b| {
            b.p.total_cmp(&a.p)
                .then(a.grid.cmp(&b.grid))
                .then(a.key.cmp(&b.key))
        });
        let mut refused = false;
        for cand in cands {
            let (add, add_frustum) = self.split_growth(cand.n);
            let next_resident = resident + add;
            let next_frustum = in_frustum + add_frustum;
            let frustum_term = det::max(next_frustum, 0.25 * next_resident);
            if !sink_ok || next_resident > max_resident || frustum_term > max_frustum {
                refused = true;
                self.stats.limit_causes[if !sink_ok {
                    LimitCause::AdmitSink
                } else if next_resident > max_resident {
                    LimitCause::AdmitResident
                } else {
                    LimitCause::AdmitFrustum
                } as usize] += 1;
                continue;
            }
            resident = next_resident;
            in_frustum = next_frustum;
            self.admit_split(cand.n, produce);
        }
        if refused {
            self.report.budget_limited = true;
        }
        self.forced_merges(produce);
        // How full the admission limits are, counting what a turn of the camera would show.
        // A turn must stay below the count at which forced merges start (the margin of the
        // hard cap, I7); the view itself below the admission limit.
        let turn = f64::from(self.turn_in_frustum())
            / f64::from(frustum_start_limit(self.config.max_in_frustum));
        let fill_now = det::max(
            det::max(resident / max_resident, in_frustum / max_frustum),
            turn,
        );
        // How far the in-frustum count itself is above the admission limit (only motion and
        // turns take it there: admission keeps the projected count below).
        let over = f64::from(self.in_frustum_count) / max_frustum;
        self.levers(refused, fill_now, over);
    }

    /// Splits undrawn cut leaves of bootstrapping grids at once (§7.6 bootstrap).
    ///
    /// Bootstrap leaves count against the admission budget like split children: the leaves that
    /// will be shown (held, or undrawn and not void) plus the families' growth stay within
    /// `select_fill` of the resident cap; the most urgent leaves split first.
    fn bootstrap_descent(&mut self) {
        let mut candidates: Vec<(f64, u32)> = Vec::new();
        let mut pending = 0.0;
        let mut pending_frustum = 0.0;
        for g in 0..self.grids.len() {
            if !self.grids[g].bootstrap || self.grids[g].views.is_empty() {
                continue;
            }
            let mut stack: Vec<u32> = self.grids[g]
                .roots
                .iter()
                .copied()
                .filter(|&r| r != NONE)
                .collect();
            while let Some(n) = stack.pop() {
                let node = self.tree.node(n);
                if node.split {
                    if let Some(children) = self.tree.children(n) {
                        stack.extend(children);
                    }
                    continue;
                }
                let undrawn = node.in_cut
                    && node.family == NONE
                    && node.sink.is_none()
                    && !(node.is_current() && node.is_void());
                if !undrawn {
                    continue;
                }
                pending += 1.0;
                if self.in_primary_frustum(g, node.key) {
                    pending_frustum += 1.0;
                }
                // An undrawn walls-only child can still belong to its parent's
                // ramp. Its own family slot is empty in that case. Count its
                // budget, but never replace it inside the active family (I9).
                if !node.never_split && node.e > 1.0 && self.role(n, NONE) == Role::Leaf {
                    let (p, _, _) = metric::priority(&self.ctx(g), node.key, node.skyline);
                    candidates.push((p, n));
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let budget = f64::from(self.config.max_resident) * self.config.select_fill;
        let budget_frustum = f64::from(self.config.max_in_frustum) * self.config.select_fill;
        let (resident, frustum) = self.projected();
        let mut projected = resident + pending;
        let mut projected_frustum = frustum + pending_frustum;
        for (_, n) in candidates {
            // The leaf is replaced by its children that will be shown.
            let (growth, growth_frustum) = self.split_growth(n);
            let node = self.tree.node(n);
            let own_frustum = f64::from(u8::from(
                self.in_primary_frustum(usize::from(node.grid), node.key),
            ));
            let next = projected - 1.0 + growth;
            let next_frustum = projected_frustum - own_frustum + growth_frustum;
            if next > budget || det::max(next_frustum, 0.25 * next) > budget_frustum {
                self.limited(LimitCause::Bootstrap);
                continue;
            }
            if self.bootstrap_needs_ramp_wall(n) {
                continue;
            }
            projected = next;
            projected_frustum = next_frustum;
            // The children are due; the walk reaches them next frame.
            self.bootstrap_split(n);
        }
    }

    /// An instant split bypasses the normal family's readiness check. Its children can
    /// uncover a wall of an already fading neighbour (I9, I10). Until that mesh is
    /// resident or the fade ends, leave this leaf to ordinary admission and check_ready.
    fn bootstrap_needs_ramp_wall(&self, n: u32) -> bool {
        let child_level = self.tree.node(n).key.level - 1;
        Face::ALL.into_iter().any(|face| {
            self.across(n, face, NONE, &mut |m, role| {
                let peer = self.tree.node(m);
                matches!(role, Role::Parent(_) | Role::Child(_))
                    && peer.key.level != child_level
                    && peer.is_dormant()
                    && (!peer.resident || peer.removing)
                    && WallBits(peer.wall_faces()).contains(face.opposite())
            })
        })
    }

    /// True when the box of `key` meets the Primary frustum of grid slot `g` at the eye or at
    /// the look-ahead point: what admission budgets against the in-frustum cap, so that the
    /// next half second of motion does not carry the count over it.
    pub(crate) fn in_primary_frustum(&self, g: usize, key: LodKey) -> bool {
        self.grids[g]
            .views
            .iter()
            .find(|v| v.kind == ViewKind::Primary)
            .is_some_and(|v| {
                let bounds = metric::bounds_of(key);
                v.frustum.as_ref().is_some_and(|f| {
                    box_in_frustum(f, v.eye, &bounds) || box_in_frustum(f, v.ahead, &bounds)
                })
            })
    }

    /// Cancels preparing families whose wish flipped or whose shape changed.
    fn cancel_stale_families(&mut self) {
        let order = self.family_order.clone();
        for f in order {
            let Some(family) = self.family(f) else {
                continue;
            };
            if family.ramp.is_some() {
                continue;
            }
            let p = family.parent;
            let kind = family.kind;
            let forced = family.forced;
            let node = self.tree.node(p);
            let valid = self.family_valid(f);
            let flipped = !forced && self.wants_change(p);
            let undrawn =
                self.grids[usize::from(node.grid)].views.is_empty() && kind == FamilyKind::Split;
            if !valid || flipped || undrawn {
                self.cancel(f);
            }
        }
    }

    /// Sorts the nodes whose last evaluation wished a change into this frame's merge and split
    /// candidates; nodes that no longer wish one leave the list.
    fn candidates(&mut self, merges: &mut Vec<u32>, splits: &mut Vec<u32>) {
        let wishes = core::mem::take(&mut self.wishes);
        let mut keep = Vec::with_capacity(wishes.len());
        for n in wishes {
            let node = self.tree.node(n);
            if !node.alive || !node.wishing {
                continue;
            }
            if !self.wants_change(n) {
                self.tree.node_mut(n).wishing = false;
                continue;
            }
            keep.push(n);
            let node = self.tree.node(n);
            if node.family != NONE {
                continue;
            }
            let g = usize::from(node.grid);
            if node.split {
                let Some(children) = self.tree.children(n) else {
                    continue;
                };
                let all_leaves = children.iter().all(|&c| {
                    let child = self.tree.node(c);
                    child.in_cut && !child.split && child.family == NONE
                });
                if all_leaves && !self.intersects_ramp(n) {
                    merges.push(n);
                }
                continue;
            }
            // Not below a family that moves its parent to the leaf state (a merge, or a
            // reversed split): those children are about to leave the cut.
            let parent_busy = node.parent != NONE
                && self.tree.node(node.parent).family != NONE
                && !self.target_split(node.parent);
            if !node.in_cut
                || parent_busy
                || self.grids[g].views.is_empty()
                || self.grids[g].bootstrap && node.sink.is_none() && !node.is_void()
                || node.key.level == 0
            {
                continue;
            }
            // A leaf splits once it is shown (or void).
            if !node.is_current() || node.is_meshed() && !(node.sink.is_some() && node.resident) {
                continue;
            }
            splits.push(n);
        }
        self.wishes = keep;
        merges.sort_by_key(|&n| (self.tree.node(n).grid, self.tree.node(n).key));
    }

    /// Projected resident and in-frustum counts: held chunks plus the members preparing
    /// families will insert, plus the room an edit group waits for (it is applied only when its
    /// inserts fit under the resident cap).
    fn projected(&self) -> (f64, f64) {
        let mut resident = f64::from(self.resident_count) + f64::from(self.group_room);
        let mut frustum = f64::from(self.in_frustum_ahead);
        for &f in &self.family_order {
            let Some(family) = self.family(f) else {
                continue;
            };
            if family.ramp.is_some() {
                continue;
            }
            match family.kind {
                FamilyKind::Split => {
                    let (add, add_frustum) = self.split_growth(family.parent);
                    resident += add;
                    frustum += add_frustum;
                }
                FamilyKind::Merge => {
                    let node = self.tree.node(family.parent);
                    if node.sink.is_none() && !node.is_void() {
                        resident += 1.0;
                    }
                }
            }
        }
        (resident, frustum)
    }

    /// Chunks a split of `p` adds: children that will be held but are not yet (resident), and
    /// the children that meet the Primary frustum and will be drawn when the ramp starts
    /// (in-frustum). A child the preparing family already inserted hidden is resident but not
    /// drawn: it counts for the in-frustum cap only.
    fn split_growth(&self, p: u32) -> (f64, f64) {
        let node = self.tree.node(p);
        let g = usize::from(node.grid);
        let grid = &self.grids[g];
        let in_frustum = |key: LodKey| self.in_primary_frustum(g, key);
        // A child that is not built yet is expected to draw only if the parent's mesh reaches
        // into its octant (the cell bounds of the parent's quads): a surface chunk's quads lie
        // in a slab, and the children above and below it are air and rock. Counting all eight
        // made admission refuse splits that add three or four chunks. (An estimate: the
        // children are counted exactly once they are built, and the caps are enforced where
        // chunks are inserted and ramps start.)
        let parent_bounds = node.summary().and_then(|s| s.bounds);
        let expected = |octant: usize| {
            parent_bounds.is_none_or(|[min, max]| {
                let offset = LodKey::octant_offset(octant);
                (0..3).all(|axis| {
                    if offset[axis] == 0 {
                        min[axis] < 16
                    } else {
                        max[axis] >= 16
                    }
                })
            })
        };
        let mut add = 0.0;
        let mut add_frustum = 0.0;
        match self.tree.children(p) {
            Some(children) => {
                for (octant, c) in children.into_iter().enumerate() {
                    let child = self.tree.node(c);
                    // Void children add nothing. A walls-only child that is not held adds
                    // nothing either: it is held only while a wall of it is on, which the
                    // solid-face rule of the walls makes rare (a few percent of the resident
                    // chunks), and it is counted as soon as it is held. Counting every one of
                    // them made admission refuse splits far below the limit.
                    if child.is_void() || (child.is_dormant() && child.sink.is_none()) {
                        continue;
                    }
                    if !child.is_current() && child.sink.is_none() && !expected(octant) {
                        continue;
                    }
                    if child.sink.is_none() {
                        add += 1.0;
                    }
                    if in_frustum(child.key) {
                        add_frustum += 1.0;
                    }
                }
            }
            None => {
                for (octant, key) in node.key.children().into_iter().enumerate() {
                    let quick = grid.snapshot.quick_class(key);
                    if quick == Some(cp_voxel::NodeClass::Empty)
                        || grid.snapshot.quick_subtree_empty(key)
                        || !expected(octant)
                    {
                        continue;
                    }
                    add += 1.0;
                    if in_frustum(key) {
                        add_frustum += 1.0;
                    }
                }
            }
        }
        (add, add_frustum)
    }

    /// Above 100 % of the resident cap or 95 % of the in-frustum cap: cancel preparing splits,
    /// then merge the lowest-priority split nodes whose children are all leaves, with fast
    /// fades, until both counts fit (§7.5). The in-frustum count moves without any change of
    /// the cut (motion, walls, the starts of the merges themselves), so its forced merges keep
    /// the margin that ramp starts keep ([`frustum_start_limit`]).
    fn forced_merges(&mut self, produce: &mut dyn Produce<M>) {
        let max_resident = f64::from(self.config.max_resident);
        let max_frustum = f64::from(frustum_start_limit(self.config.max_in_frustum));
        let (resident, frustum) = self.projected();
        if resident <= max_resident && frustum <= max_frustum {
            return;
        }
        self.limited(LimitCause::ForcedMerge);
        // Preparing splits first, lowest priority first.
        let mut preparing: Vec<(f64, u32)> = self
            .family_order
            .iter()
            .filter_map(|&f| {
                let family = self.family(f)?;
                (family.ramp.is_none() && family.kind == FamilyKind::Split).then(|| {
                    let node = self.tree.node(family.parent);
                    let (p, _, _) =
                        metric::priority(&self.ctx(usize::from(node.grid)), node.key, node.skyline);
                    (p, f)
                })
            })
            .collect();
        preparing.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (_, f) in preparing {
            let (resident, frustum) = self.projected();
            if resident <= max_resident && frustum <= max_frustum {
                return;
            }
            self.cancel(f);
        }
        // Then forced merges.
        let mut candidates: Vec<(f64, u32, u32, u32)> = Vec::new();
        for g in 0..self.grids.len() {
            for r in 0..self.grids[g].roots.len() {
                let root = self.grids[g].roots[r];
                if root != NONE {
                    self.collect_mergeable(root, &mut candidates);
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.3.cmp(&b.3)));
        let (mut resident, mut frustum) = self.projected();
        for (_, held, held_frustum, n) in candidates {
            if resident <= max_resident && frustum <= max_frustum {
                break;
            }
            let frustum_need = frustum > max_frustum;
            if frustum_need && resident <= max_resident && held_frustum == 0 {
                continue;
            }
            self.admit_merge(n, true, produce);
            resident -= f64::from(held) - 1.0;
            frustum -= f64::from(held_frustum);
        }
    }

    /// Split nodes whose children are all held-or-void leaves: `(p, held, held in frustum, n)`.
    fn collect_mergeable(&self, n: u32, out: &mut Vec<(f64, u32, u32, u32)>) {
        let node = self.tree.node(n);
        if !node.split || node.family != NONE {
            return;
        }
        let Some(children) = self.tree.children(n) else {
            return;
        };
        let leaves = children.iter().all(|&c| {
            let child = self.tree.node(c);
            child.in_cut && !child.split && child.family == NONE
        });
        if leaves && !self.intersects_ramp(n) {
            // A merge next to a chunk of a waiting edit group could need that chunk's walls,
            // which only the group builds: it might never be ready (and the group may wait
            // for exactly the room this merge was to make). Such merges come last, after
            // every other one ([`NEAR_GROUP_PENALTY`]): with the solid-face rule of the
            // walls few chunks are held for their walls alone, so the merges away from a
            // group may free too little, and most merges next to one need no wall of it.
            let mut around = Vec::new();
            self.adjacent(n, NONE, &mut around);
            let near_group = around.iter().any(|&m| self.tree.node(m).group != 0);
            let g = usize::from(node.grid);
            let grid = &self.grids[g];
            let primary = grid.views.iter().find(|v| v.kind == ViewKind::Primary);
            let mut held = 0;
            let mut held_frustum = 0;
            for &c in &children {
                let child = self.tree.node(c);
                if child.sink.is_some() {
                    held += 1;
                    if primary.is_some_and(|v| {
                        v.frustum.as_ref().is_some_and(|f| {
                            box_in_frustum(f, v.eye, &metric::bounds_of(child.key))
                        })
                    }) {
                        held_frustum += 1;
                    }
                }
            }
            if held > 1 {
                let (p, _, _) = metric::priority(&self.ctx(g), node.key, node.skyline);
                let penalty = if near_group { NEAR_GROUP_PENALTY } else { 0.0 };
                out.push((p + penalty, held, held_frustum, n));
            }
            return;
        }
        for c in children {
            self.collect_mergeable(c, out);
        }
    }

    /// Advances the pressure levers (§7.5).
    ///
    /// `fill` is the larger share of the two admission limits in use after this frame's
    /// admissions: projected resident chunks over their limit, and the projected in-frustum
    /// count or the largest turn probe ([`Core::turn_in_frustum`]) over theirs.
    ///
    /// The levers also step early, without waiting for a second of refusals, while `fill` is at
    /// least [`LEVER_EARLY_FILL`] (a recorded deviation from §7.5). An episode of refusals
    /// otherwise lasts the lever delay plus the time the merges take, 1.5 to 2 s, more than
    /// the 2 % of a route's frames gate A2 allows; and the first two bias steps free nothing
    /// that is already split (a split node merges only below `1 / 1.15`), so after a turn into
    /// a full view the refusals went on for four seconds. Stepping while the limit comes near
    /// keeps the splits from being asked for in the first place.
    ///
    /// `over` is the in-frustum count over its admission limit. Above 1 with refused splits
    /// (a turn of the camera into a full view: admission never takes the count there), the
    /// levers jump to the first step whose bias is at least `1.15 · b₀ · √over`, `b₀` being
    /// the pressure bias before the count went over: the count falls with the square of the
    /// bias, and only a bias above the merge hysteresis frees chunks that were split at `b₀`. One step per half second took four seconds of refusals to get
    /// there (the `edge` route's corner, gate A2).
    pub(crate) fn levers(&mut self, refused: bool, fill: f64, over: f64) {
        let clock = self.clock_ms;
        let before = self.pressure.level;
        let merge_factor = self.config.merge_factor();
        let p = &mut self.pressure;
        let early = fill >= LEVER_EARLY_FILL;
        // An early step follows only a fill that went on rising after the last one: a step
        // stops new splits at once but frees little that is split, so stepping on while the
        // fill merely stays high overshoots (the bias reached 1.48 on the `edge` route).
        // Early steps end at the last bias step below 1.2 ([`LEVER_EARLY_MAX`]); a higher bias
        // takes refused splits.
        let rising = early && fill > p.step_fill + LEVER_RISE && p.level < LEVER_EARLY_MAX;
        if early {
            p.last_pressure_ms = Some(clock);
        }
        if over <= LEVER_JUMP_OVER {
            p.jump_base = p.bias();
        }
        if refused {
            p.relaxed_since = None;
            p.last_refused_ms = Some(clock);
            p.last_pressure_ms = Some(clock);
            let since = *p.refused_since.get_or_insert(clock);
            if (rising || clock.wrapping_sub(since) >= LEVER_DELAY_MS)
                && clock.wrapping_sub(p.last_step_ms) >= LEVER_STEP_MS
                && p.level < LEVER_MAX
            {
                p.level += 1;
                p.last_step_ms = clock;
                p.step_fill = fill;
            }
            if over > LEVER_JUMP_OVER {
                let target = merge_factor * p.jump_base * over.sqrt();
                let mut level = p.level;
                while level < LEVER_MAX && (Pressure { level, ..*p }).bias() < target {
                    level += 1;
                }
                if level > p.level {
                    p.level = level;
                    p.last_step_ms = clock;
                    p.step_fill = fill;
                }
            }
        } else if early {
            p.relaxed_since = None;
            if rising && clock.wrapping_sub(p.last_step_ms) >= LEVER_STEP_MS && p.level < LEVER_MAX
            {
                p.level += 1;
                p.last_step_ms = clock;
                p.step_fill = fill;
            }
        } else {
            p.step_fill = 0.0;
            // One episode of refusals goes on through short gaps: at the limit the refusals
            // come in bursts (a split is refused, a family ends, the next split fits), and an
            // episode that ended with every free frame never lasted the second after which
            // the levers act; the bursts went on for the whole low pass (gate A2).
            let recent = p
                .last_refused_ms
                .is_some_and(|at| clock.wrapping_sub(at) < LEVER_GAP_MS);
            if !recent {
                p.refused_since = None;
            }
            // And a lever is not given back while its episode is that young: relaxed after
            // two seconds below 70 %, the gain it had switched off came back, the splits it
            // asked for were refused, and the levers cycled with a second of refusals each.
            // (The gains only: a pressure bias is given back by the rule alone, so that the
            // bias stays as low as the caps allow.)
            // The early bias steps (up to 1.158) are held as well, for a shorter time: given
            // back after two seconds they came back with the next rise of the ground, a pump
            // of five seconds on the low pass, and every step down leaves the leaves between
            // the two thresholds too coarse in sight (the refine latency of gate A4). A higher
            // bias is still given back by the rule alone.
            let calm_ms = if p.level > LEVER_EARLY_MAX {
                0
            } else if p.level > 2 {
                LEVER_BIAS_CALM_MS
            } else {
                LEVER_CALM_MS
            };
            let calm = p
                .last_pressure_ms
                .is_none_or(|at| clock.wrapping_sub(at) >= calm_ms);
            // Land jumps to the final bias in one step. Apply the same
            // area estimate as on the way up, including the 30% margin
            // for the restored silhouette and the other bodies' demand.
            let low = calm
                && (p.land_release <= 1. || fill * p.land_release * p.land_release < 0.7)
                && f64::from(self.resident_count) < 0.7 * f64::from(self.config.max_resident)
                && f64::from(self.in_frustum_count) < 0.7 * f64::from(self.config.max_in_frustum);
            if low {
                let since = *p.relaxed_since.get_or_insert(clock);
                if clock.wrapping_sub(since) >= LEVER_RELAX_MS
                    && clock.wrapping_sub(p.last_step_ms) >= LEVER_STEP_MS
                    && p.level > 0
                {
                    p.level -= 1;
                    p.last_step_ms = clock;
                }
            } else {
                p.relaxed_since = None;
            }
        }
        // Only the silhouette lever needs a full walk: the pressure bias moves the thresholds
        // like any bias change (the drift of the odometer makes due the nodes it reaches, see
        // `ingest`), and the skyline nodes, whose gain the first lever switches, become due
        // here. (Every step used to request a full walk: eleven frames at the visit cap, the
        // 99th percentile of the walk on the low pass, gate A6.)
        let now = self.pressure.level;
        if (now < 2) != (before < 2) {
            // The silhouette gain: a node knows its band only while the gain is on.
            self.walk.full = true;
        }
        if (now < 1) != (before < 1) {
            self.aside_due();
            for g in 0..self.grids.len() {
                for i in 0..self.grids[g].skyline.len() {
                    let n = self.grids[g].skyline[i];
                    if self.tree.node(n).alive {
                        self.make_due(n);
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Requests (§7.7, frame side)
    // ---------------------------------------------------------------------------------------

    /// Flags node `n` as wanting a single build.
    pub(crate) fn want(&mut self, n: u32) {
        let node = self.tree.node_mut(n);
        if !node.wanted {
            node.wanted = true;
        }
        if !self.want_list.contains(&n) {
            self.want_list.push(n);
        }
    }

    /// Band and key of a request for `key` of grid slot `g` (`deferred`: band 3).
    fn band_key(
        &self,
        g: usize,
        key: LodKey,
        e: f64,
        e_eye: f64,
        skyline: bool,
        deferred: bool,
    ) -> (u8, u32) {
        let (p, in_frustum, _) = metric::priority(&self.ctx(g), key, skyline);
        let band = if deferred {
            3
        } else if e_eye > 1.0 && in_frustum {
            0
        } else if e > 1.0 && in_frustum {
            1
        } else {
            2
        };
        (band, metric::queue_key(p))
    }

    fn request(
        &self,
        g: usize,
        kind: BuildKind,
        revisions: [u64; 8],
        band: u8,
        key: u32,
        publish_frame: u64,
    ) -> BuildRequest {
        let grid = &self.grids[g];
        let level = kind.key().level;
        let disk = grid.desc.cache_salt.is_some()
            && self
                .config
                .disk
                .as_ref()
                .is_some_and(|d| level >= d.min_level);
        BuildRequest {
            grid: grid.desc.grid,
            cube: grid.desc.cube,
            kind,
            snapshot: grid.snapshot.clone(),
            revisions,
            band,
            key,
            disk,
            publish_frame,
            cache_salt: grid.desc.cache_salt,
        }
    }

    /// Step 9: builds the wanted set and hands it to the production side.
    pub(crate) fn publish(&mut self, capacity: SinkCapacity, produce: &mut dyn Produce<M>) {
        let mut wanted = core::mem::take(&mut self.wanted);
        wanted.clear();
        // Families.
        let order = self.family_order.clone();
        for f in order {
            let Some(family) = self.family(f).cloned() else {
                continue;
            };
            let p = family.parent;
            let g = usize::from(family.grid);
            match (family.kind, family.ramp) {
                (FamilyKind::Split, None) => {
                    let Some(children) = self.tree.children(p) else {
                        continue;
                    };
                    let need = children.iter().any(|&c| {
                        let child = self.tree.node(c);
                        !child.is_current() && child.group == 0
                    });
                    if need {
                        let revisions = children.map(|c| self.tree.node(c).rev);
                        let publish_frame = if revisions == family.revisions {
                            family.publish_frame
                        } else {
                            if let Some(fam) = self.families[f as usize].as_mut() {
                                fam.revisions = revisions;
                                fam.publish_frame = self.frame;
                            }
                            self.frame
                        };
                        let node = self.tree.node(p);
                        let (band, key) =
                            self.band_key(g, node.key, node.e, node.e_eye, node.skyline, false);
                        wanted.push(self.request(
                            g,
                            BuildKind::Family { parent: node.key },
                            revisions,
                            band,
                            key,
                            publish_frame,
                        ));
                    }
                    // Prefetch is not needed while the family itself waits.
                }
                (FamilyKind::Split, Some(_)) => {
                    // Prefetch the families of children that are about to split (§7.7).
                    let Some(children) = self.tree.children(p) else {
                        continue;
                    };
                    for c in children {
                        let child = self.tree.node(c);
                        if child.key.level == 0 || child.children != NONE || child.never_split {
                            continue;
                        }
                        // The incremental walk can sleep through the prefetch threshold
                        // (0.7) on its way to a split (1.0). Only children of an active
                        // split ramp need the current look-ahead error here.
                        let (now, _) = self.eval_node(c, None);
                        if now.e <= PREFETCH_E {
                            continue;
                        }
                        let keys = child.key.children();
                        let snapshot = &self.grids[g].snapshot;
                        let revisions = core::array::from_fn(|i| snapshot.revision(keys[i]));
                        let (_, key) =
                            self.band_key(g, child.key, now.e, now.e_eye, child.skyline, true);
                        // The frame this prefetch (its identity and revisions) was first
                        // published, not its parent family's: Deterministic mode applies results
                        // exactly `latency_frames` after it (§7.12).
                        let frame = self.frame;
                        let entry =
                            self.prefetches
                                .entry((family.grid, child.key))
                                .or_insert(Prefetch {
                                    revisions,
                                    frame,
                                    seen: frame,
                                });
                        if entry.revisions != revisions {
                            *entry = Prefetch {
                                revisions,
                                frame,
                                seen: frame,
                            };
                        }
                        entry.seen = frame;
                        let publish_frame = entry.frame;
                        let child_key = child.key;
                        wanted.push(self.request(
                            g,
                            BuildKind::Family { parent: child_key },
                            revisions,
                            3,
                            key,
                            publish_frame,
                        ));
                    }
                }
                (FamilyKind::Merge, _) => {}
            }
        }
        // Prefetches not published this frame are forgotten (published again later, they are new
        // requests).
        let frame = self.frame;
        self.prefetches.retain(|_, prefetch| prefetch.seen == frame);
        // Single builds.
        let list = core::mem::take(&mut self.want_list);
        let mut keep = Vec::with_capacity(list.len());
        for n in list {
            let node = self.tree.node(n);
            if !node.alive || !node.wanted || node.group != 0 {
                if node.alive {
                    self.tree.node_mut(n).wanted = false;
                }
                continue;
            }
            if node.is_current() && !matches!(node.content, Content::Lazy | Content::Cached { .. })
            {
                self.tree.node_mut(n).wanted = false;
                continue;
            }
            if keep.contains(&n) {
                continue;
            }
            let g = usize::from(node.grid);
            let merge_parent = self
                .family(node.family)
                .is_some_and(|f| f.kind == FamilyKind::Merge);
            let (band, key) =
                self.band_key(g, node.key, node.e, node.e_eye, node.skyline, merge_parent);
            let rev = node.rev;
            let mut revisions = [0; 8];
            revisions[0] = rev;
            let publish_frame = if node.publish_rev == rev && node.publish_frame != 0 {
                node.publish_frame
            } else {
                self.frame.max(1)
            };
            let node = self.tree.node_mut(n);
            node.publish_rev = rev;
            node.publish_frame = publish_frame;
            node.last_used = self.frame;
            let key_of = node.key;
            wanted.push(self.request(
                g,
                BuildKind::Single { key: key_of },
                revisions,
                band,
                key,
                publish_frame,
            ));
            keep.push(n);
        }
        self.want_list = keep;
        self.report.queued = wanted.len() as u32;
        self.last_wanted = wanted.len();
        if capacity.pending_bytes <= BACKPRESSURE_BYTES {
            produce.set_wanted(self.frame, &mut wanted);
        }
        wanted.clear();
        self.wanted = wanted;
    }

    // ---------------------------------------------------------------------------------------
    // Counts
    // ---------------------------------------------------------------------------------------

    /// Counts drawn, in-frustum and lagging chunks (§7.5 counts, A4 lag).
    /// One turn probe per frame (see [`TURN_PROBES`]): the number of drawn chunks whose box
    /// meets the Primary frustum turned by this frame's probe rotation, summed over the grids.
    /// A hierarchical walk like the in-frustum count's; it runs at the end of the frame.
    fn probe_turns(&mut self) {
        let clock = self.clock_ms;
        let slot = (self.frame % TURN_PROBES as u64) as usize;
        let (axis, angle) = turn_probe(slot);
        let mut count = 0_u32;
        let mut primary = false;
        for g in 0..self.grids.len() {
            let Some(view) = self.grids[g]
                .views
                .iter()
                .find(|v| v.kind == ViewKind::Primary)
            else {
                continue;
            };
            primary = true;
            let rotation = view.rotation * det::dquat_from_axis_angle(axis, angle);
            let frustum = crate::view::frustum(rotation, view.fov_y, view.aspect);
            let eye = view.eye;
            let mut stack: Vec<u32> = self.grids[g]
                .roots
                .iter()
                .copied()
                .filter(|&r| r != NONE)
                .collect();
            while let Some(n) = stack.pop() {
                let node = self.tree.node(n);
                if !box_in_frustum(&frustum, eye, &metric::bounds_of(node.key)) {
                    continue;
                }
                if node.sink.is_some()
                    && node.resident
                    && node.shown.fade.keeps_any(clock)
                    && (node.is_meshed() || !node.shown.walls.is_empty())
                    && self.role(n, NONE).is_in()
                {
                    count += 1;
                }
                if node.split
                    && let Some(children) = self.tree.children(n)
                {
                    stack.extend(children);
                }
            }
        }
        if !primary {
            self.turn_counts = [0; TURN_PROBES];
            return;
        }
        self.turn_counts[slot] = count;
    }

    /// The largest in-frustum count a turn of the Primary camera is known to reach: the
    /// maximum of the turn probes and of the count at the eye.
    pub(crate) fn turn_in_frustum(&self) -> u32 {
        self.turn_counts
            .iter()
            .copied()
            .fold(self.in_frustum_count, u32::max)
    }

    pub(crate) fn count(&mut self) {
        let clock = self.clock_ms;
        let mut drawn = 0;
        let mut hidden = 0;
        let mut dormant = 0;
        for &n in &self.held {
            let node = self.tree.node(n);
            if node.shown.fade == crate::sink::FadeCmd::Hidden {
                hidden += 1;
            }
            if node.is_dormant() {
                dormant += 1;
            }
            if node.resident
                && node.shown.fade.keeps_any(clock)
                && (node.is_meshed() || !node.shown.walls.is_empty())
            {
                drawn += 1;
            }
        }
        let mut in_frustum = 0_u32;
        let mut in_frustum_ahead = 0_u32;
        let mut lag_total = 0_u32;
        let mut lagging = 0_u32;
        let mut lag_max: f64 = 0.0;
        for g in 0..self.grids.len() {
            let Some(view) = self.grids[g]
                .views
                .iter()
                .find(|v| v.kind == ViewKind::Primary)
                .cloned()
            else {
                continue;
            };
            let Some(frustum) = view.frustum else {
                continue;
            };
            let mut stack: Vec<u32> = self.grids[g]
                .roots
                .iter()
                .copied()
                .filter(|&r| r != NONE)
                .collect();
            while let Some(n) = stack.pop() {
                let node = self.tree.node(n);
                let bounds: DAabb = metric::bounds_of(node.key);
                let at_eye = box_in_frustum(&frustum, view.eye, &bounds);
                if !at_eye && !box_in_frustum(&frustum, view.ahead, &bounds) {
                    continue;
                }
                let role = self.role(n, NONE);
                let descend = node.split;
                if role.is_in() && node.sink.is_some() {
                    let draws = node.is_meshed() || !node.shown.walls.is_empty();
                    if draws && node.resident && node.shown.fade.keeps_any(clock) {
                        in_frustum_ahead += 1;
                        if at_eye {
                            in_frustum += 1;
                        }
                    }
                    // Lag: drawn non-void leaves; a fading parent counts until its level passes 8.
                    let counts = match role {
                        Role::Leaf | Role::Child(_) => node.is_meshed(),
                        Role::Parent(f) => {
                            node.is_meshed()
                                && self.family(f).and_then(|f| f.ramp).is_some_and(|r| {
                                    r.ramp == FadeRamp::Up && r.level(clock) <= FADE_LEVELS / 2
                                })
                        }
                        Role::Out => false,
                    };
                    if at_eye {
                        // e_eye with σ = 1 and no look-ahead at the current eye (A4): the walk
                        // re-evaluates a node only when its decision may change, so the value it
                        // stored can be far behind for a leaf that already wants to split.
                        let never = node.never_split;
                        let family = node.family;
                        let mut e_eye = if never {
                            0.0
                        } else {
                            metric::e_at_eye(&view, node.key, self.config.tau_px)
                        };
                        // A leaf the core hides from the eye is not seen, so it does not lag,
                        // however coarse it is (§7.4: the metric's e of an occluded node is
                        // 0): the far faces of the body behind the horizon reached e_eye 14
                        // and "refined" after a minute, when they came into view.
                        if e_eye > 1.0 && self.hidden_at_eye(g, node.key) {
                            e_eye = 0.0;
                        }
                        if counts {
                            lag_total += 1;
                            if e_eye > 1.15 && !never {
                                lagging += 1;
                            }
                            if !never {
                                lag_max = det::max(lag_max, e_eye);
                            }
                        }
                        let drawn_leaf =
                            node.is_meshed() && matches!(role, Role::Leaf | Role::Child(_));
                        let node = self.tree.node_mut(n);
                        node.e_eye = e_eye;
                        if drawn_leaf && e_eye > 1.0 {
                            node.lag_since_ms.get_or_insert(clock);
                        } else if drawn_leaf && family == NONE {
                            node.lag_since_ms = None;
                        }
                    }
                }
                if descend && let Some(children) = self.tree.children(n) {
                    stack.extend(children);
                }
            }
        }
        self.probe_turns();
        self.in_frustum_count = in_frustum;
        self.in_frustum_ahead = in_frustum_ahead;
        self.report.drawn = drawn;
        self.report.hidden = hidden;
        self.report.dormant_resident = dormant;
        self.report.in_frustum = in_frustum;
        self.report.lag_share = if lag_total == 0 {
            0.0
        } else {
            f64::from(lagging) / f64::from(lag_total)
        };
        self.report.lag_max = lag_max;
    }
}
