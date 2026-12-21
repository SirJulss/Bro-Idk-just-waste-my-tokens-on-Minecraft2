//! The render residency (STREAMING.md §3.5, §7.1): [`Streamer`] and its frame-thread update.

use std::collections::VecDeque;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Instant;

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::det;
use cp_core::face::Face;
use cp_core::ids::GridId;
use cp_core::math::{DAabb, DVec3, Frustum};
use cp_voxel::{NodeClass, VoxelSnapshot};
use rustc_hash::FxHashMap;

use crate::check::InvariantError;
use crate::config::{StreamConfig, StreamMode, StreamTables};
use crate::grid::{GridDesc, GridState, RootSet, StreamFrame, ViewMemo};
use crate::ids::FamilyId;
use crate::metric;
use crate::octree::{Content, NONE, Tree};
use crate::seam::{BuildKind, BuildRequest, BuildResult, CachedMesh, Produce};
use crate::select::{Aside, Prefetch, Pressure, Walk};
use crate::sink::{Display, FadeCmd, FadeRole, MeshBackend, RenderSink};
use crate::stats::{FrameReport, LimitCause, Rate, Samples, StreamStats};
use crate::transition::{BIG_DROP_BYTES, EditGroup, Family, FamilyKind, GroupMember};
use crate::view::{ViewKind, ViewParams, box_in_frustum};
use crate::walls::Role;

/// Errors of the streamer's API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    /// The grid was never added (or was removed).
    UnknownGrid(GridId),
    /// The grid was added before.
    DuplicateGrid(GridId),
    /// The root set is not valid ([`RootSet::is_valid`]).
    InvalidRoots,
    /// The disk cache could not be opened.
    Disk(String),
    /// A [`StreamConfig`] field is out of range.
    InvalidConfig(String),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownGrid(grid) => write!(f, "unknown grid {grid:?}"),
            Self::DuplicateGrid(grid) => write!(f, "grid {grid:?} was added before"),
            Self::InvalidRoots => write!(f, "invalid root set"),
            Self::Disk(message) => write!(f, "disk mesh cache: {message}"),
            Self::InvalidConfig(message) => write!(f, "invalid stream config: {message}"),
        }
    }
}

impl std::error::Error for StreamError {}

/// Which side of a fading family [`Streamer::force_cut`] shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ForcedCut {
    /// Only the parent.
    Parent,
    /// Only the children.
    Children,
}

/// Every `n`-th frame of Deterministic mode compares the incremental walk with a full walk.
const WALK_CHECK_EVERY: u64 = 64;
/// Nodes the lifetime sweep looks at per frame.
const TTL_SWEEP: u32 = 256;
/// Drawn chunks whose LodLag heat is refreshed per frame while that view is on.
const HEAT_REFRESH: usize = 128;
/// Rounding margin of the frustum tests that prune a Frustum view's re-marking, m (plus a
/// relative part of the box size): a subtree is skipped only when its grown box misses both
/// frustums, so no child whose own test meets one can be missed.
const FRUSTUM_MARGIN_M: f64 = 1.0;

/// A Frustum view's move between two frames: its eye and demand frustum before and after.
#[derive(Clone, Copy, Debug)]
struct Turn {
    old_eye: DVec3,
    old: Option<Frustum>,
    new_eye: DVec3,
    new: Option<Frustum>,
    /// Old and new C10 cone and whole-body weight for the same optics.
    apertures: Option<[crate::view::Aperture; 2]>,
}

/// `inside_v` of a Frustum view (§7.2): the box meets its demand frustum (always without one).
fn inside_demand(frustum: Option<&Frustum>, eye: DVec3, bounds: &DAabb) -> bool {
    frustum.is_none_or(|f| box_in_frustum(f, eye, bounds))
}

/// The frame-thread state of the streamer, independent of the backend type.
pub(crate) struct Core<M> {
    pub config: StreamConfig,
    pub mode: StreamMode,
    pub tables: StreamTables,
    pub bytes_of: fn(&M) -> u64,
    pub grids: Vec<GridState>,
    pub tree: Tree<M>,
    pub families: Vec<Option<Family>>,
    pub family_free: Vec<u32>,
    /// Open family slots in the order they were opened (deterministic iteration).
    pub family_order: Vec<u32>,
    pub next_family: u64,
    pub groups: VecDeque<EditGroup<M>>,
    pub next_group: u64,
    pub walk: Walk,
    pub walk_stack: Vec<(u32, u8)>,
    pub pressure: Pressure,
    pub aside: Aside,
    pub frame: u64,
    pub clock_ms: u32,
    pub taa_cut: bool,
    pub last_frame: Option<u64>,
    /// Sink operations issued this frame.
    pub ops_used: u32,
    /// Sink operations reserved by this frame's units (upper bounds; groups count exactly).
    pub reserved: u32,
    /// Something changed the cut or its families this frame (not settled).
    pub activity: bool,
    pub bytes_used: u64,
    pub resident_count: u32,
    pub in_frustum_count: u32,
    /// Drawn chunks meeting the Primary frustum at the eye or at the look-ahead point.
    pub in_frustum_ahead: u32,
    /// The last count of every turn probe ([`crate::select::TURN_PROBES`]).
    pub turn_counts: [u32; crate::select::TURN_PROBES],
    /// Every node held by the sink.
    pub held: Vec<u32>,
    pub held_quads: u64,
    pub pool_total: u64,
    pub report: FrameReport,
    pub stats: StreamStats,
    pub refine: Samples,
    pub rate: Rate,
    pub accepted_non_empty: u32,
    pub dirty: Vec<u32>,
    pub removals: Vec<u32>,
    pub insert_queue: Vec<(u32, u32)>,
    pub replace_queue: Vec<u32>,
    pub display_queue: Vec<(u32, Display)>,
    pub pending_resident: Vec<u32>,
    pub pending_keep: Vec<(ChunkKey, CachedMesh<M>)>,
    pub want_list: Vec<u32>,
    /// Nodes whose last evaluation wished a split or a merge (admission candidates).
    pub wishes: Vec<u32>,
    pub wanted: Vec<BuildRequest>,
    pub results: Vec<BuildResult<M>>,
    pub last_wanted: usize,
    pub failed: Vec<u32>,
    pub scratch: Vec<u32>,
    pub scratch_ready: Vec<u32>,
    pub lag_heat: bool,
    /// Explicit E5 telescope demand, isolated from primary and map views.
    eyepiece: Option<(GridId, crate::ViewId)>,
    pub heat_cursor: usize,
    pub forced: Vec<(u32, ForcedCut)>,
    pub pending_roots: Vec<(GridId, RootSet)>,
    pub ttl_cursor: u32,
    pub validate_frames: bool,
    pub production: crate::seam::ProduceStats,
    /// First publication of each prefetch family request, by grid slot and parent key.
    pub prefetches: FxHashMap<(u16, LodKey), Prefetch>,
    /// Chunks an edit group waiting for room under the resident cap needs (counted by
    /// admission and forced merges until the group fits).
    pub group_room: u32,
    /// The frame that started the last applied skyline pass (§7.2: every 8th frame).
    pub skyline_frame: u64,
    /// The skyline pass under way.
    pub sky: crate::silhouette::SkyPass,
    /// Last frame that changed families, the sink or the cut.
    pub change_frame: u64,
}

impl<M: Clone + Send + 'static> Core<M> {
    fn new(config: StreamConfig, tables: StreamTables, bytes_of: fn(&M) -> u64) -> Self {
        let mode = config.mode;
        Self {
            config,
            mode,
            tables,
            bytes_of,
            grids: Vec::new(),
            tree: Tree::default(),
            families: Vec::new(),
            family_free: Vec::new(),
            family_order: Vec::new(),
            next_family: 1,
            groups: VecDeque::new(),
            next_group: 1,
            walk: Walk::default(),
            walk_stack: Vec::new(),
            pressure: Pressure::default(),
            aside: Aside::default(),
            frame: 0,
            clock_ms: 0,
            taa_cut: false,
            last_frame: None,
            ops_used: 0,
            reserved: 0,
            activity: false,
            bytes_used: 0,
            resident_count: 0,
            in_frustum_count: 0,
            in_frustum_ahead: 0,
            turn_counts: [0; crate::select::TURN_PROBES],
            held: Vec::new(),
            held_quads: 0,
            pool_total: 0,
            report: FrameReport::default(),
            stats: StreamStats::default(),
            refine: Samples::default(),
            rate: Rate::default(),
            accepted_non_empty: 0,
            dirty: Vec::new(),
            removals: Vec::new(),
            insert_queue: Vec::new(),
            replace_queue: Vec::new(),
            display_queue: Vec::new(),
            pending_resident: Vec::new(),
            pending_keep: Vec::new(),
            want_list: Vec::new(),
            wishes: Vec::new(),
            wanted: Vec::new(),
            results: Vec::new(),
            last_wanted: 0,
            failed: Vec::new(),
            scratch: Vec::new(),
            scratch_ready: Vec::new(),
            lag_heat: false,
            eyepiece: None,
            heat_cursor: 0,
            forced: Vec::new(),
            pending_roots: Vec::new(),
            ttl_cursor: 0,
            validate_frames: false,
            production: crate::seam::ProduceStats::default(),
            prefetches: FxHashMap::default(),
            group_room: 0,
            skyline_frame: 0,
            sky: crate::silhouette::SkyPass::default(),
            change_frame: 0,
        }
    }

    // ---------------------------------------------------------------------------------------
    // Lookup
    // ---------------------------------------------------------------------------------------

    /// The slot of `grid`.
    pub(crate) fn grid_slot(&self, grid: GridId) -> Option<usize> {
        self.grids.binary_search_by(|g| g.desc.grid.cmp(&grid)).ok()
    }

    /// The node of `key` in grid slot `g`, if it exists.
    pub(crate) fn find(&self, g: usize, key: LodKey) -> Option<u32> {
        let state = self.grids.get(g)?;
        let mut x = state.root_of(key)?;
        loop {
            let node = self.tree.node(x);
            if node.key.level == key.level {
                return (node.key == key).then_some(x);
            }
            let first = node.children;
            if first == NONE {
                return None;
            }
            let next = key.ancestor_at(node.key.level - 1)?;
            x = first + next.octant() as u32;
        }
    }

    // ---------------------------------------------------------------------------------------
    // Grids
    // ---------------------------------------------------------------------------------------

    fn add_grid(
        &mut self,
        desc: GridDesc,
        snapshot: &Arc<VoxelSnapshot>,
    ) -> Result<(), StreamError> {
        if !desc.roots.is_valid() {
            return Err(StreamError::InvalidRoots);
        }
        let slot = match self.grids.binary_search_by(|g| g.desc.grid.cmp(&desc.grid)) {
            Ok(_) => return Err(StreamError::DuplicateGrid(desc.grid)),
            Err(slot) => slot,
        };
        // Node grid indices after `slot` move by one.
        for node in &mut self.tree.nodes {
            if node.alive && usize::from(node.grid) >= slot {
                node.grid += 1;
            }
        }
        for family in self.families.iter_mut().flatten() {
            if usize::from(family.grid) >= slot {
                family.grid += 1;
            }
        }
        for group in &mut self.groups {
            if usize::from(group.grid) >= slot {
                group.grid += 1;
            }
        }
        self.grids
            .insert(slot, GridState::new(desc, Arc::clone(snapshot)));
        // Keyed by grid slot, which moved; republished prefetches start anew.
        self.prefetches.clear();
        self.create_roots(slot);
        self.walk.cursor = None;
        self.walk.lap_dirty = false;
        self.walk.full = true;
        Ok(())
    }

    fn create_roots(&mut self, g: usize) {
        let roots: Vec<LodKey> = self.grids[g].desc.roots.keys().collect();
        for (i, key) in roots.into_iter().enumerate() {
            if self.grids[g].roots[i] != NONE {
                continue;
            }
            let rev = self.grids[g].snapshot.revision(key);
            let n = self.tree.alloc_root(key, g as u16, rev, self.frame);
            self.grids[g].roots[i] = n;
            let node = self.tree.node_mut(n);
            node.in_cut = true;
            self.init_quick(n);
            if !self.tree.node(n).is_current() {
                self.want(n);
            }
            self.mark_dirty(n);
        }
        self.grids[g].bootstrap = true;
    }

    /// Removes every node of grid slot `g` from the sink and frees them (no fade: explicit).
    fn clear_grid(&mut self, g: usize, sink: &mut dyn RenderSink<M>, produce: &mut dyn Produce<M>) {
        let order = self.family_order.clone();
        for f in order {
            if self
                .family(f)
                .is_some_and(|family| usize::from(family.grid) == g)
            {
                self.families[f as usize] = None;
                self.family_free.push(f);
                self.family_order.retain(|&h| h != f);
            }
        }
        self.groups.retain(|group| usize::from(group.grid) != g);
        let held = self.held.clone();
        for n in held {
            if usize::from(self.tree.node(n).grid) == g {
                if let Some(id) = self.tree.node(n).sink {
                    sink.remove(id);
                    self.report.sink_ops += 1;
                }
                self.forget_sink(n, produce, false);
            }
        }
        let roots = core::mem::take(&mut self.grids[g].roots);
        for &root in &roots {
            if root == NONE {
                continue;
            }
            self.tree.node_mut(root).family = NONE;
            self.free_below(root, produce);
            let content = self.tree.free_root(root);
            Self::drop_content_now(content, produce);
        }
        self.grids[g].roots = vec![NONE; roots.len()];
        // Keyed by grid slot, which this change may shift; republished prefetches start anew.
        self.prefetches.clear();
        self.purge_lists();
    }

    /// Frees the subtree below `n`; meshes go to the housekeeping thread when big.
    fn free_below(&mut self, n: u32, produce: &mut dyn Produce<M>) {
        if let Some(children) = self.tree.children(n) {
            for c in children {
                self.tree.node_mut(c).family = NONE;
                self.free_below(c, produce);
            }
        }
        let mut contents = Vec::new();
        self.tree
            .free_children(n, &mut |_, _, _, content| contents.push(content));
        for content in contents {
            Self::drop_content_now(content, produce);
        }
    }

    fn drop_content_now(content: Content<M>, produce: &mut dyn Produce<M>) {
        if let Content::Held { mesh, bytes, .. } = content
            && bytes > BIG_DROP_BYTES
        {
            produce.defer_drop(Box::new(mesh));
        }
    }

    /// Drops dead nodes from the frame lists.
    fn purge_lists(&mut self) {
        let tree = &self.tree;
        let alive = |n: &u32| tree.node(*n).alive;
        self.dirty.retain(alive);
        self.removals.retain(alive);
        self.replace_queue.retain(alive);
        self.pending_resident.retain(alive);
        self.want_list.retain(alive);
        self.wishes.retain(alive);
        self.failed.retain(alive);
        self.insert_queue.retain(|(_, n)| tree.node(*n).alive);
    }

    fn remove_grid(
        &mut self,
        grid: GridId,
        sink: &mut dyn RenderSink<M>,
        produce: &mut dyn Produce<M>,
    ) {
        let Some(g) = self.grid_slot(grid) else {
            return;
        };
        self.clear_grid(g, sink, produce);
        let state = self.grids.remove(g);
        produce.defer_drop(Box::new(state.snapshot));
        // Revisions are session-local counters of the grid's world: a grid added later under the
        // same id starts at 0 again, so nothing cached or in flight for this one may reach it.
        produce.forget_grid(grid);
        for node in &mut self.tree.nodes {
            if node.alive && usize::from(node.grid) > g {
                node.grid -= 1;
            }
        }
        for family in self.families.iter_mut().flatten() {
            if usize::from(family.grid) > g {
                family.grid -= 1;
            }
        }
        for group in &mut self.groups {
            if usize::from(group.grid) > g {
                group.grid -= 1;
            }
        }
        self.walk.cursor = None;
        self.walk.lap_dirty = false;
        self.walk.full = true;
    }

    /// Applies root-set changes requested by `set_roots`.
    fn apply_root_changes(&mut self, sink: &mut dyn RenderSink<M>, produce: &mut dyn Produce<M>) {
        let changes = core::mem::take(&mut self.pending_roots);
        for (grid, roots) in changes {
            let Some(g) = self.grid_slot(grid) else {
                continue;
            };
            let old = self.grids[g].desc.roots;
            if old == roots {
                continue;
            }
            let grows = old.level == roots.level
                && old.min.cmpge(roots.min).all()
                && old.max.cmple(roots.max).all();
            if grows {
                // Keep the old roots, add the new ones as bootstrap leaves.
                let mut nodes = vec![NONE; roots.len()];
                for (i, key) in old.keys().enumerate() {
                    if let Some(j) = roots.index_of(key.pos) {
                        nodes[j] = self.grids[g].roots[i];
                    }
                }
                self.grids[g].desc.roots = roots;
                self.grids[g].roots = nodes;
                self.create_roots(g);
            } else {
                self.clear_grid(g, sink, produce);
                self.grids[g].desc.roots = roots;
                self.grids[g].roots = vec![NONE; roots.len()];
                self.create_roots(g);
            }
            self.walk.cursor = None;
            self.walk.lap_dirty = false;
            self.walk.full = true;
        }
    }

    // ---------------------------------------------------------------------------------------
    // Sink bookkeeping
    // ---------------------------------------------------------------------------------------

    /// Records that node `n` was just inserted into the sink.
    pub(crate) fn note_held(&mut self, n: u32) {
        self.resident_count += 1;
        let quads = self
            .tree
            .node(n)
            .summary()
            .map_or(0, |s| u64::from(s.quads));
        self.held_quads += quads;
        let slot = self.held.len() as u32;
        self.held.push(n);
        let frame = self.frame;
        let node = self.tree.node_mut(n);
        let previous = self.grids[usize::from(node.grid)]
            .held_by_key
            .insert(node.key, n);
        debug_assert!(previous.is_none());
        node.held_slot = slot;
        node.last_used = frame;
    }

    /// Records that node `n` left the sink: its mesh goes to the memory cache.
    pub(crate) fn note_removed(&mut self, n: u32, produce: &mut dyn Produce<M>) {
        let clock = self.clock_ms;
        let node = self.tree.node(n);
        let draws = node.is_meshed() || !node.shown.walls.is_empty();
        if node.resident && draws && node.shown.fade.keeps_any(clock) {
            log::warn!(
                "cp-stream: {:?} left the sink while it kept a threshold ({:?})",
                node.key,
                node.shown
            );
            self.stats.removed_while_drawn += 1;
        }
        self.forget_sink(n, produce, true);
    }

    /// Clears the sink state of `n`; `cache` sends a held mesh to the memory cache.
    fn forget_sink(&mut self, n: u32, produce: &mut dyn Produce<M>, cache: bool) {
        let node = self.tree.node(n);
        if node.sink.is_none() {
            return;
        }
        let quads = node.summary().map_or(0, |s| u64::from(s.quads));
        let slot = node.held_slot as usize;
        let removed = self.grids[usize::from(node.grid)]
            .held_by_key
            .remove(&node.key);
        debug_assert_eq!(removed, Some(n));
        self.held_quads = self.held_quads.saturating_sub(quads);
        self.resident_count = self.resident_count.saturating_sub(1);
        if slot < self.held.len() && self.held[slot] == n {
            self.held.swap_remove(slot);
            if let Some(&moved) = self.held.get(slot) {
                self.tree.node_mut(moved).held_slot = slot as u32;
            }
        } else if let Some(pos) = self.held.iter().position(|&m| m == n) {
            self.held.swap_remove(pos);
            if let Some(&moved) = self.held.get(pos) {
                self.tree.node_mut(moved).held_slot = pos as u32;
            }
        }
        let node = self.tree.node_mut(n);
        node.sink = None;
        node.resident = false;
        node.sink_bytes = 0;
        node.removing = false;
        node.shown = Display::HIDDEN;
        if !matches!(node.content, Content::Held { .. }) {
            return;
        }
        if cache {
            // The mesh goes to the memory cache; the node remembers its summary.
            let summary = node.summary().copied().unwrap_or_default();
            self.drop_content(n);
            let node = self.tree.node_mut(n);
            if node.content_rev == node.rev {
                node.content = Content::Cached { summary };
            }
        } else {
            let node = self.tree.node_mut(n);
            let content = core::mem::replace(&mut node.content, Content::Unknown);
            Self::drop_content_now(content, produce);
        }
    }

    /// Schedules the removal of the walls-only chunk `n` whose mask became empty: the removal
    /// is that mask change, so what it shows at this clock is no wall.
    fn schedule_dormant_removal(&mut self, n: u32) {
        self.tree.node_mut(n).shown.walls = crate::sink::WallBits::NONE;
        self.schedule_removal(n);
    }

    /// Schedules the removal of `n` from the sink in this frame's sink operations.
    pub(crate) fn schedule_removal(&mut self, n: u32) {
        let node = self.tree.node_mut(n);
        if node.sink.is_some() && !node.removing {
            node.removing = true;
            self.removals.push(n);
        }
    }

    /// The display node `n` should show now (§6.3, §5.3).
    pub(crate) fn desired_display(&self, n: u32) -> Display {
        let role = self.role(n, NONE);
        let fade = match role {
            Role::Out => return Display::HIDDEN,
            Role::Leaf => FadeCmd::Full,
            Role::Parent(f) => self
                .family(f)
                .and_then(|family| family.ramp)
                .map_or(FadeCmd::Full, |ramp| ramp.fade(FadeRole::Parent)),
            Role::Child(f) => self
                .family(f)
                .and_then(|family| family.ramp)
                .map_or(FadeCmd::Full, |ramp| ramp.fade(FadeRole::Child)),
        };
        let fade = match role {
            Role::Parent(f) | Role::Child(f) => {
                match self
                    .forced
                    .iter()
                    .find(|(g, _)| *g == f)
                    .map(|(_, cut)| *cut)
                {
                    Some(ForcedCut::Parent) => {
                        if matches!(role, Role::Parent(_)) {
                            FadeCmd::Full
                        } else {
                            FadeCmd::Hidden
                        }
                    }
                    Some(ForcedCut::Children) => {
                        if matches!(role, Role::Child(_)) {
                            FadeCmd::Full
                        } else {
                            FadeCmd::Hidden
                        }
                    }
                    None => fade,
                }
            }
            _ => fade,
        };
        let debug = if self.lag_heat {
            // At the current eye: the walk's stored value can be far behind (§6.10 LodLag).
            det::min(255.0, 64.0 * self.fresh_e_eye(n)) as u8
        } else {
            0
        };
        Display {
            walls: self.mask_rule(n, NONE),
            fade,
            debug,
        }
    }

    // ---------------------------------------------------------------------------------------
    // The update (§7.1)
    // ---------------------------------------------------------------------------------------

    fn update(
        &mut self,
        frame: &StreamFrame<'_>,
        sink: &mut dyn RenderSink<M>,
        produce: &mut dyn Produce<M>,
    ) -> FrameReport {
        if self.last_frame == Some(frame.frame) {
            return self.repeat_frame(sink);
        }
        let start = Instant::now();
        self.begin_frame(frame, sink, produce);
        {
            cp_core::profile_scope!("cp_stream::apply");
            self.apply_receipts(frame, produce);
            self.drain_results(produce);
            self.poll_residency(sink);
        }
        let after_apply = Instant::now();
        let capacity = sink.capacity();
        {
            cp_core::profile_scope!("cp_stream::select");
            self.update_skylines();
            let after_skylines = Instant::now();
            self.walk_step();
            let after_walk = Instant::now();
            self.admit(capacity, produce);
            let parts = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e6;
            self.report.select_parts_us = [
                parts(after_apply, after_skylines),
                parts(after_skylines, after_walk),
                parts(after_walk, Instant::now()),
            ];
        }
        let after_select = Instant::now();
        {
            cp_core::profile_scope!("cp_stream::apply");
            self.transitions(sink, produce);
        }
        let after_transitions = Instant::now();
        {
            cp_core::profile_scope!("cp_stream::walls");
            self.walls_step();
        }
        let after_walls = Instant::now();
        {
            cp_core::profile_scope!("cp_stream::apply");
            self.emit(sink, produce);
        }
        let after_emit = Instant::now();
        {
            cp_core::profile_scope!("cp_stream::publish");
            self.publish(sink.capacity(), produce);
        }
        let after_publish = Instant::now();
        self.end_frame(produce);
        let us = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1e6;
        self.report.apply_us = us(start, after_apply)
            + us(after_select, after_transitions)
            + us(after_walls, after_emit);
        self.report.select_us = us(after_apply, after_select);
        self.report.walls_us = us(after_transitions, after_walls);
        self.report.publish_us = us(after_emit, after_publish);
        self.report
    }

    /// A second update of the same frame: only the forced cuts are applied (the pop probe
    /// renders one frame with the parent cut and with the children cut).
    fn repeat_frame(&mut self, sink: &mut dyn RenderSink<M>) -> FrameReport {
        let forced = self.forced.clone();
        for (f, _) in forced {
            for m in self.members(f) {
                if m == NONE {
                    continue;
                }
                if let Some(id) = self.tree.node(m).sink {
                    let display = self.desired_display(m);
                    if display != self.tree.node(m).shown {
                        sink.set_display(id, display);
                        self.tree.node_mut(m).shown = display;
                        self.report.sink_ops += 1;
                    }
                }
            }
        }
        self.report
    }

    fn begin_frame(
        &mut self,
        frame: &StreamFrame<'_>,
        sink: &mut dyn RenderSink<M>,
        produce: &mut dyn Produce<M>,
    ) {
        // Forced cuts last for the frame they were set in.
        let forced = core::mem::take(&mut self.forced);
        for (f, _) in forced {
            for m in self.members(f) {
                if m != NONE {
                    self.mark_dirty(m);
                    self.tree.node_mut(m).unit_frame = frame.frame;
                }
            }
        }
        self.last_frame = Some(frame.frame);
        self.frame = frame.frame;
        self.clock_ms = frame.clock_ms;
        self.taa_cut = frame.taa_cut;
        self.report = FrameReport {
            frame: frame.frame,
            ..FrameReport::default()
        };
        self.ops_used = 0;
        self.reserved = 0;
        self.activity = false;
        self.bytes_used = 0;
        self.accepted_non_empty = 0;
        self.insert_queue.clear();
        self.apply_root_changes(sink, produce);
        self.ingest(frame, produce);
    }

    /// Takes the frame's snapshots and views; advances the odometers; requests a full walk when
    /// a view appeared or vanished or its optics, face side or occluder side changed.
    ///
    /// Two changes are cheaper than a full walk (§7.5): a bias change moves every split and
    /// merge threshold distance of level L by at most `2^L` times the drift it adds to the
    /// odometer, so only the nodes whose slack it uses up become due; a Frustum view that moves
    /// or turns can change `inside_v` only for nodes that meet its demand frustum before or
    /// after, which become due (its distances are covered by the travel).
    fn ingest(&mut self, frame: &StreamFrame<'_>, produce: &mut dyn Produce<M>) {
        let pressure = if matches!(self.mode, StreamMode::Deterministic { .. }) {
            Pressure::default()
        } else {
            self.pressure
        };
        let pressure_bias = pressure.bias();
        self.pressure.land_release = 1.;
        let mut full = false;
        let mut retarget: Vec<(usize, Turn)> = Vec::new();
        // The largest gain a node of an omni view can carry (the metric takes the larger one).
        let gain = det::max(
            1.0,
            det::max(self.config.silhouette_gain, self.config.skyline_gain),
        );
        let threshold_factor = self.config.merge_factor() / self.config.tau_px;
        let mut seen = vec![false; self.grids.len()];
        let joint = ViewParams::joint_steps(frame.grids.iter().map(|g| g.snapshot.as_ref())) > 0;
        let aside = frame.views.iter().any(|v| v.kind != ViewKind::Primary);
        for gf in frame.grids {
            let Some(g) = self.grid_slot(gf.grid) else {
                log::warn!("cp-stream: frame names unknown grid {:?}", gf.grid);
                continue;
            };
            seen[g] = true;
            if !Arc::ptr_eq(&self.grids[g].snapshot, gf.snapshot) {
                let old = core::mem::replace(&mut self.grids[g].snapshot, Arc::clone(gf.snapshot));
                produce.defer_drop(Box::new(old));
            }
            let mut views = Vec::with_capacity(gf.views.len());
            for view in gf.views.iter().filter(|v| v.draw) {
                let Some(desc) = frame.views.iter().find(|d| d.id == view.view) else {
                    continue;
                };
                let cube = self.grids[g].desc.cube.as_ref();
                let secondary = joint
                    && cube.is_some_and(|c| {
                        let previous = self.grids[g]
                            .views
                            .iter()
                            .find(|v| v.id == desc.id && v.kind == desc.kind)
                            .and_then(|v| v.secondary);
                        c.secondary(view.eye, previous)
                    });
                // The aggregate pressure bias must not undo the optical
                // limit on a body seen through a second view.
                let bias = det::clamp(
                    if secondary {
                        desc.lod_bias
                    } else {
                        det::max(desc.lod_bias, pressure_bias)
                    },
                    1.,
                    1.5,
                );
                let mut params = ViewParams::new(
                    desc,
                    view,
                    &self.config,
                    bias,
                    cube,
                    &gf.snapshot.base().identity().key,
                    !secondary && pressure.level > u8::from(joint),
                );
                if params.land_pressure && !secondary && pressure.level == 1 + u8::from(joint) {
                    self.pressure.land_release =
                        det::max(self.pressure.land_release, params.bias / bias);
                }
                if joint && let Some(cube) = &self.grids[g].desc.cube {
                    params.secondary = Some(secondary);
                    // Deterministic mode fixes the bias. Admission still
                    // shares the cut between sky and ground at the same
                    // step as the skyline and silhouette levers.
                    params.share_budget(cube, self.pressure.level, aside);
                }
                if self.eyepiece == Some((gf.grid, desc.id)) {
                    params.request_eyepiece_detail(self.config.tau_px);
                }
                views.push(params);
            }
            views.sort_by_key(|v| v.id);
            self.grids[g].views = views;
        }
        for (g, seen) in seen.into_iter().enumerate() {
            if !seen {
                self.grids[g].views.clear();
            }
        }
        for g in 0..self.grids.len() {
            // H-D2: a quantised far eye can jump by kilometres while the
            // near eye rests. Only consume slack in the moving reference frame.
            let mut travel: f64 = 0.0;
            let mut drift: f64 = 0.0;
            let grid = &self.grids[g];
            let memo: Vec<ViewMemo> = grid
                .views
                .iter()
                .map(|v| ViewMemo {
                    id: v.id,
                    eye: v.eye,
                    ahead: v.ahead,
                    eye_side: v.eye_side,
                    inside_occluder: grid.occluder.contains(v.eye),
                    rotation: v.rotation,
                    focal: v.focal,
                    fov_y: v.fov_y,
                    aspect: v.aspect,
                    bias: v.bias,
                    land_pressure: v.land_pressure,
                    reserve: v.reserve,
                    sky_pixel: v.sky_pixel,
                    kind: v.kind,
                    demand: v.demand,
                })
                .collect();
            if memo.len() != grid.memo.len() {
                full = true;
            } else {
                for (i, (now, before)) in memo.iter().zip(&grid.memo).enumerate() {
                    if now.id != before.id
                        || now.kind != before.kind
                        || now.eye_side != before.eye_side
                        || now.inside_occluder != before.inside_occluder
                        || now.focal != before.focal
                        || now.fov_y != before.fov_y
                        || now.aspect != before.aspect
                        // The band's gain can change even at fixed bias.
                        || now.land_pressure != before.land_pressure
                        || now.reserve != before.reserve
                        || now.sky_pixel != before.sky_pixel
                    {
                        full = true;
                    }
                    if now.bias != before.bias {
                        // The threshold distance of a level-L node for this view is
                        // `2^L · f · σ · k / (τ · b)` (k = 1.15 for split nodes); b₁ of level 1
                        // moves at most as much as b.
                        let sigma = if now.kind == ViewKind::Frustum {
                            grid.views[i].eyepiece_gain
                        } else {
                            gain
                        };
                        let shift = now.focal
                            * sigma
                            * threshold_factor
                            * (1.0 / now.bias - 1.0 / before.bias).abs();
                        drift = det::max(drift, shift);
                    }
                    if now.kind == ViewKind::Frustum
                        && (now.eye != before.eye || now.rotation != before.rotation)
                    {
                        retarget.push((
                            g,
                            Turn {
                                old_eye: before.eye,
                                old: before.demand,
                                new_eye: now.eye,
                                new: now.demand,
                                apertures: grid.views[i].aperture_change(
                                    before.eye,
                                    before.rotation,
                                    grid.desc.cube.as_ref(),
                                ),
                            },
                        ));
                    }
                    travel = det::max(
                        travel,
                        det::max(
                            (now.eye - before.eye).length(),
                            (now.ahead - before.ahead).length(),
                        ),
                    );
                }
            }
            let grid = &mut self.grids[g];
            grid.memo = memo;
            if !drift.is_finite() {
                full = true;
                drift = 0.0;
            }
            grid.odo.travel += travel;
            grid.odo.drift += drift;
        }
        if full {
            self.walk.full = true;
        } else {
            for (g, turn) in retarget {
                self.mark_frustum_change(g, &turn);
            }
        }
        self.report.bias = self
            .grids
            .iter()
            .flat_map(|g| g.views.iter())
            .find(|v| v.kind == ViewKind::Primary)
            .map_or(1.0, |v| v.bias);
    }

    /// Makes due every node of grid slot `g` whose `inside_v` for the moved Frustum view flips:
    /// its box meets the demand frustum before or after the move, not both. A subtree whose box,
    /// grown by a rounding margin, meets neither frustum holds no such node (boxes nest).
    fn mark_frustum_change(&mut self, g: usize, turn: &Turn) {
        let mut stack: Vec<u32> = self.grids[g]
            .roots
            .iter()
            .copied()
            .filter(|&r| r != NONE)
            .collect();
        while let Some(n) = stack.pop() {
            let key = self.tree.node(n).key;
            let bounds = metric::bounds_of(key);
            let before = inside_demand(turn.old.as_ref(), turn.old_eye, &bounds);
            let after = inside_demand(turn.new.as_ref(), turn.new_eye, &bounds);
            // Inside the unchanged 5% rectangle a circle can move across
            // a box, or the apparent size can change the C10 gain.
            if before != after
                || (before
                    && turn.apertures.is_some_and(|[old, new]| {
                        old.weight(turn.old_eye, &bounds) != new.weight(turn.new_eye, &bounds)
                    }))
            {
                self.make_due(n);
            }
            let Some(children) = self.tree.children(n) else {
                continue;
            };
            let margin = FRUSTUM_MARGIN_M + 1e-4 * f64::from(key.chunk_extent());
            let grown = bounds.expand(margin);
            if inside_demand(turn.old.as_ref(), turn.old_eye, &grown)
                || inside_demand(turn.new.as_ref(), turn.new_eye, &grown)
            {
                stack.extend(children);
            }
        }
    }

    /// Step 1: the frame's edit receipts, in order (§7.8).
    fn apply_receipts(&mut self, frame: &StreamFrame<'_>, produce: &mut dyn Produce<M>) {
        for gf in frame.grids {
            if gf.receipts.is_empty() {
                continue;
            }
            let Some(g) = self.grid_slot(gf.grid) else {
                continue;
            };
            let roots = self.grids[g].desc.roots;
            let mut candidates: Vec<u32> = Vec::new();
            let mut occluder_dirty = false;
            for receipt in gf.receipts {
                for &key in &receipt.dirty {
                    if !roots.contains(key) {
                        continue;
                    }
                    produce.invalidate(ChunkKey::new(gf.grid, key));
                    if key.level == 0 {
                        occluder_dirty = true;
                    }
                    // The buried rule (§7.3) of the nodes around an edited chunk is decided
                    // anew: what they remember of their opaque shell is void.
                    for dz in -1..=1 {
                        for dy in -1..=1 {
                            for dx in -1..=1 {
                                let near = LodKey::new(
                                    key.level,
                                    key.pos + cp_core::math::IVec3::new(dx, dy, dz),
                                );
                                if let Some(m) = self.find(g, near) {
                                    self.tree.node_mut(m).opaque_shell = false;
                                    self.tree.node_mut(m).shell_block = NONE;
                                    self.make_due(m);
                                }
                            }
                        }
                    }
                    let Some(n) = self.find(g, key) else {
                        // Ancestors that exist lose their subtree-empty knowledge.
                        self.clear_subtree_empty(g, key);
                        continue;
                    };
                    let node = self.tree.node_mut(n);
                    node.rev = receipt.revision;
                    self.clear_subtree_empty(g, key);
                    self.make_due(n);
                    candidates.push(n);
                }
                for change in &receipt.class_changes {
                    let Some(n) = self.find(g, change.key) else {
                        continue;
                    };
                    let displayed = self.role(n, NONE).is_in() || self.tree.node(n).sink.is_some();
                    let node = self.tree.node_mut(n);
                    if displayed {
                        node.pending_class = Some(change.after);
                    } else {
                        node.class = Some(change.after);
                    }
                    self.make_due(n);
                }
            }
            if occluder_dirty {
                let before = self.grids[g].occluder.clone();
                let snapshot = Arc::clone(&self.grids[g].snapshot);
                self.grids[g].occluder.rebuild(&snapshot);
                if self.grids[g].occluder != before {
                    self.walk.full = true;
                }
            }
            candidates.sort_unstable();
            candidates.dedup();
            let mut members = Vec::new();
            for n in candidates {
                let role = self.role(n, NONE);
                let node = self.tree.node(n);
                if role.is_in() {
                    members.push(n);
                } else if node.sink.is_some() {
                    // A hidden member of a preparing family: its family requests it again.
                } else if node.content.is_known() && node.family == NONE {
                    let parent_family = if node.parent == NONE {
                        NONE
                    } else {
                        self.tree.node(node.parent).family
                    };
                    if parent_family == NONE {
                        self.drop_content(n);
                    }
                }
            }
            if members.is_empty() {
                continue;
            }
            self.open_group(g, &members, true, produce);
        }
    }

    /// Opens a group of the displayed nodes `members` of grid slot `g` (the chunks one frame's
    /// receipts made dirty, `edit`, or rebuilds of failed builds) and requests it at Interactive
    /// priority (§7.8). The walls-only neighbours whose wall turns on because a member stops
    /// being opaque join it as helpers: their meshes must be shown in the same flush (I11), and
    /// building them through the streaming queue would hold the group back for many frames.
    pub(crate) fn open_group(
        &mut self,
        g: usize,
        members: &[u32],
        edit: bool,
        produce: &mut dyn Produce<M>,
    ) {
        let id = self.next_group;
        self.next_group += 1;
        let helpers = self.walls_to_open(members, produce);
        let mut group_members = Vec::with_capacity(members.len() + helpers.len());
        let mut requests = Vec::with_capacity(members.len() + helpers.len());
        for (&n, aux) in members
            .iter()
            .map(|n| (n, false))
            .chain(helpers.iter().map(|n| (n, true)))
        {
            let node = self.tree.node_mut(n);
            if !aux {
                node.group = id;
            }
            let (key, rev) = (node.key, node.rev);
            group_members.push(GroupMember {
                key,
                rev,
                outcome: None,
                aux,
            });
            let mut revisions = [0; 8];
            revisions[0] = rev;
            requests.push(self.request_for_group(g, key, revisions));
        }
        group_members.sort_by_key(|m| m.key);
        self.groups.push_back(EditGroup {
            id,
            grid: g as u16,
            frame: self.frame,
            members: group_members,
            edit,
            room_since: None,
        });
        produce.request_group(id, requests);
    }

    /// The walls-only display-set nodes next to `members` (at another level, across a face on
    /// which they have walls) that hold no mesh and whose wall towards a member turns on when
    /// that member's newest class is not opaque (§5.3 rule (b)). Cached meshes are taken at
    /// once; the others are returned, in a deterministic order.
    fn walls_to_open(&mut self, members: &[u32], produce: &mut dyn Produce<M>) -> Vec<u32> {
        let mut found: Vec<(u32, Face)> = Vec::new();
        for &n in members {
            let node = self.tree.node(n);
            let opens =
                node.is_opaque() && node.pending_class.is_some_and(|c| c != NodeClass::Opaque);
            if !opens {
                continue;
            }
            let level = node.key.level;
            for face in Face::ALL {
                self.across(n, face, NONE, &mut |m, _| {
                    if self.tree.node(m).key.level != level {
                        found.push((m, face.opposite()));
                    }
                    false
                });
            }
        }
        let mut helpers: Vec<u32> = Vec::new();
        for (m, toward) in found {
            if members.contains(&m) || helpers.contains(&m) {
                continue;
            }
            let node = self.tree.node(m);
            if node.sink.is_some()
                || !node.is_dormant()
                || !crate::sink::WallBits(node.wall_faces()).contains(toward)
                || (node.is_current() && matches!(node.content, Content::Held { .. }))
            {
                continue;
            }
            if self.fetch_cached_with(m, produce, false) {
                continue;
            }
            helpers.push(m);
        }
        helpers
    }

    /// A Single request of an edit group for `key` of grid slot `g` (Interactive; band and key
    /// do not apply).
    pub(crate) fn request_for_group(
        &self,
        g: usize,
        key: LodKey,
        revisions: [u64; 8],
    ) -> BuildRequest {
        let grid = &self.grids[g];
        let disk = grid.desc.cache_salt.is_some()
            && self
                .config
                .disk
                .as_ref()
                .is_some_and(|d| key.level >= d.min_level);
        BuildRequest {
            grid: grid.desc.grid,
            cube: grid.desc.cube,
            kind: BuildKind::Single { key },
            snapshot: Arc::clone(&grid.snapshot),
            revisions,
            band: 0,
            key: 0,
            disk,
            publish_frame: self.frame,
            cache_salt: grid.desc.cache_salt,
        }
    }

    /// An edit may add content: the chunk and its existing ancestors lose `subtree_empty`.
    fn clear_subtree_empty(&mut self, g: usize, key: LodKey) {
        let Some(root) = self.grids[g].root_of(key) else {
            return;
        };
        let mut x = root;
        loop {
            let node = self.tree.node_mut(x);
            if node.subtree_empty {
                node.subtree_empty = false;
                if matches!(node.content, Content::Void) && node.class == Some(NodeClass::Empty) {
                    // Its void-ness came from the quick queries; rebuild it when needed.
                    node.content = Content::Unknown;
                }
            }
            if node.key.level == key.level {
                return;
            }
            let first = node.children;
            let Some(next) = key.ancestor_at(node.key.level - 1) else {
                return;
            };
            if first == NONE {
                return;
            }
            x = first + next.octant() as u32;
        }
    }

    /// Step 2: drains build results (at most `max_results` or `max_result_ms` in Realtime).
    fn drain_results(&mut self, produce: &mut dyn Produce<M>) {
        let reproducible = !matches!(self.mode, StreamMode::Realtime | StreamMode::Settle);
        let max = if reproducible {
            usize::MAX
        } else {
            self.config.max_results as usize
        };
        let start = Instant::now();
        let mut taken = 0_usize;
        let mut results = core::mem::take(&mut self.results);
        loop {
            results.clear();
            let batch = if reproducible {
                usize::MAX
            } else {
                (max - taken).min(16)
            };
            if batch == 0 {
                break;
            }
            produce.poll(&mut results, batch);
            if results.is_empty() {
                break;
            }
            taken += results.len();
            for result in results.drain(..) {
                self.handle_result(result);
            }
            if reproducible {
                break;
            }
            if start.elapsed().as_secs_f64() * 1e3 >= self.config.max_result_ms || taken >= max {
                break;
            }
        }
        self.results = results;
        self.report.results = taken as u32;
    }

    fn handle_result(&mut self, result: BuildResult<M>) {
        let Some(g) = self.grid_slot(result.grid) else {
            return;
        };
        if let Some(id) = result.group {
            if let Some(group) = self.groups.iter_mut().find(|group| group.id == id) {
                for (key, rev, outcome) in result.items {
                    if let Some(member) = group
                        .members
                        .iter_mut()
                        .find(|m| m.key == key && m.rev == rev && m.outcome.is_none())
                    {
                        member.outcome = Some(outcome);
                    }
                }
            }
            return;
        }
        let grid_id = result.grid;
        for (key, rev, outcome) in result.items {
            let accept = self.find(g, key).filter(|&n| {
                let node = self.tree.node(n);
                node.rev == rev
                    && node.group == 0
                    && (!node.is_current()
                        || matches!(node.content, Content::Lazy | Content::Cached { .. }))
            });
            let Some(n) = accept else {
                self.report.stale += 1;
                self.stats.stale += 1;
                if let crate::seam::BuildOutcome::Mesh {
                    class,
                    mesh,
                    summary,
                } = outcome
                {
                    let bytes = (self.bytes_of)(&mesh);
                    self.pending_keep.push((
                        ChunkKey::new(grid_id, key),
                        CachedMesh {
                            revision: rev,
                            class,
                            mesh,
                            summary,
                            bytes,
                        },
                    ));
                }
                continue;
            };
            let held = self.tree.node(n).sink.is_some();
            if matches!(outcome, crate::seam::BuildOutcome::Mesh { .. }) {
                self.accepted_non_empty += 1;
            }
            self.apply_outcome(n, rev, outcome, true);
            if held {
                // A hidden member got a new mesh (after an edit): replace or remove its item.
                if matches!(self.tree.node(n).content, Content::Held { .. }) {
                    self.replace_queue.push(n);
                } else {
                    self.schedule_removal(n);
                }
            }
            if self.role(n, NONE).is_in() {
                self.mark_around(n);
            }
            self.class_learned(n);
        }
    }

    /// Step 3: residency feedback. Masks depend on the display set, not on residency, so a
    /// completed upload changes no display; it only makes families and the bootstrap ready.
    fn poll_residency(&mut self, sink: &mut dyn RenderSink<M>) {
        let mut pending = core::mem::take(&mut self.pending_resident);
        pending.retain(|&n| {
            let node = self.tree.node(n);
            let Some(id) = node.sink.filter(|_| node.alive && !node.resident) else {
                return false;
            };
            if sink.is_resident(id) {
                self.tree.node_mut(n).resident = true;
                false
            } else {
                true
            }
        });
        self.pending_resident = pending;
    }

    /// Step 6: ends, groups, reversals, starts, failed retries.
    fn transitions(&mut self, sink: &mut dyn RenderSink<M>, produce: &mut dyn Produce<M>) {
        let cap = self.config.max_sink_ops;
        // Failed builds are retried after their back-off (§5.4). A failed chunk the cut shows
        // stays void until its new mesh is shown: it is rebuilt as a group, which inserts the
        // mesh in the flush that applies it (a cut leaf never shows Unknown content or a mesh
        // that is not resident). One that is not shown is built when next needed.
        let clock = self.clock_ms;
        let failed = core::mem::take(&mut self.failed);
        let mut still = Vec::with_capacity(failed.len());
        let mut retry: Vec<u32> = Vec::new();
        for n in failed {
            let node = self.tree.node(n);
            let Some(failure) = node.failure.filter(|_| node.alive) else {
                continue;
            };
            if clock.wrapping_sub(failure.retry_ms) >= 1 << 31 {
                still.push(n);
                continue;
            }
            if node.group != 0 {
                // Already rebuilt in a group (an edit's), which records a new failure itself.
                continue;
            }
            if self.role(n, NONE).is_in() {
                retry.push(n);
            } else {
                self.tree.node_mut(n).content = Content::Unknown;
            }
        }
        self.failed = still;
        retry.sort_by_key(|&n| (self.tree.node(n).grid, self.tree.node(n).key));
        retry.dedup();
        let mut first = 0;
        while first < retry.len() {
            let g = self.tree.node(retry[first]).grid;
            let end = first
                + retry[first..]
                    .iter()
                    .take_while(|&&n| self.tree.node(n).grid == g)
                    .count();
            let members: Vec<u32> = retry[first..end].to_vec();
            self.open_group(usize::from(g), &members, false, produce);
            first = end;
        }
        // Ended ramps, oldest first. The first unit of a frame may exceed the cap on its own, so
        // that no family is too large to ever end.
        let order = self.family_order.clone();
        for &f in &order {
            let Some(ramp) = self.family(f).and_then(|family| family.ramp) else {
                continue;
            };
            if !ramp.ended(clock) {
                continue;
            }
            let cost = self.family_cost(f);
            if self.reserved > 0 && self.reserved + cost > cap {
                continue;
            }
            self.reserved += cost;
            self.finish(f);
        }
        // Edit groups (they reserve and issue their operations themselves), oldest first. A
        // group that waits does not hold back a later one that shares no chunk with it: each
        // group stays atomic, and a chunk in two groups is shown in the order of its revisions.
        self.group_room = 0;
        let mut waiting: rustc_hash::FxHashSet<(u16, LodKey)> = rustc_hash::FxHashSet::default();
        let mut i = 0;
        while i < self.groups.len() {
            let group = &self.groups[i];
            let free = group
                .members
                .iter()
                .all(|m| !waiting.contains(&(group.grid, m.key)));
            if free && self.apply_group_at(i, sink, produce) {
                continue;
            }
            let group = &self.groups[i];
            waiting.extend(group.members.iter().map(|m| (group.grid, m.key)));
            i += 1;
        }
        let mut reserved = self.reserved;
        // I7: a start draws the family's hidden members and the walls-only neighbours whose
        // walls it turns on, and a reversal brings back the members that no longer keep a
        // threshold, at once. Admission keeps its projection at 80 % of the cap, but walls, merge
        // parents, reversals and motion are not in it: a ramp change that would carry the
        // in-frustum count (at the eye or the look-ahead point, `ahead`) over 95 % of the cap
        // waits; the rest is for motion. A merge, forced or wanted (it ends with fewer chunks),
        // starts while the count at the eye (`eye`) stays within that limit, one per frame
        // beyond it, and every one once the cap itself is exceeded.
        let max_frustum = u64::from(self.config.max_in_frustum);
        let start_limit = u64::from(crate::select::frustum_start_limit(
            self.config.max_in_frustum,
        ));
        let resident_over = self.resident_count > self.config.max_resident;
        let mut ahead = u64::from(self.in_frustum_ahead);
        let mut eye = u64::from(self.in_frustum_count);
        let mut recovering = false;
        // Reversals.
        let order = self.family_order.clone();
        for &f in &order {
            let Some(family) = self.family(f) else {
                continue;
            };
            let Some(ramp) = family.ramp else {
                continue;
            };
            if family.forced {
                continue;
            }
            let p = family.parent;
            let flip = self.wants_change(p);
            if flip && !ramp.ended(clock) {
                let growth = self.reversal_growth(f);
                if ahead + growth > start_limit {
                    self.limited(LimitCause::StartFrustum);
                    continue;
                }
                let cost = self
                    .members(f)
                    .iter()
                    .filter(|&&m| m != NONE && self.tree.node(m).sink.is_some())
                    .count() as u32;
                if reserved + cost > cap {
                    continue;
                }
                reserved += cost;
                ahead += growth;
                eye += growth;
                self.reverse(f);
            }
        }
        // Starts, most urgent first.
        let ramping = self
            .family_order
            .iter()
            .filter(|&&f| self.is_ramping(f))
            .count() as u32;
        let mut open = ramping;
        let mut started = 0_u32;
        let mut preparing: Vec<(f64, u64, u32)> = self
            .family_order
            .iter()
            .filter_map(|&f| {
                let family = self.family(f)?;
                if family.ramp.is_some() {
                    return None;
                }
                let node = self.tree.node(family.parent);
                let (p, _, _) = crate::metric::priority(
                    &self.ctx(usize::from(node.grid)),
                    node.key,
                    node.skyline,
                );
                Some((p, family.id.0, f))
            })
            .collect();
        preparing.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, _, f) in preparing {
            // Ends earlier in this frame may have changed the family's shape.
            if !self.family_valid(f) {
                self.cancel(f);
                continue;
            }
            if !self.check_ready(f, produce) {
                continue;
            }
            // A family none of whose members is held changes nothing on screen: it switches at
            // once and takes neither a ramp slot nor one of the frame's starts. (Half of the
            // families of a low pass are such: air above the ground, rock below it. Fading
            // them for 250 ms filled the 128 slots, and the visible families waited 22 frames
            // on average for a slot: gates A2 and A4.)
            let unseen = self.pace(f) == crate::transition::Pace::Unseen;
            if !unseen
                && (open >= self.config.max_open_families
                    || started >= self.config.max_new_transitions)
            {
                self.stats.slot_waits += 1;
                continue;
            }
            let p = self.members(f)[0];
            if self.intersects_ramp(p) {
                continue;
            }
            // Every merge, forced or wanted, ends with fewer chunks than it starts with, so it
            // takes the forced merges' rule: a wanted merge held back by the split rule while
            // the count is above the start limit would never start, and forced merges skip
            // nodes that already have a family, so the count would stay above the cap for good
            // (a camera that jumps from a forest to a mountain view in Settle mode: 1,769
            // merges waiting at 1,782 chunks in the frustum).
            let (shrinks, growth) = self.family(f).map_or((true, 0), |family| {
                (
                    family.forced || family.kind == FamilyKind::Merge,
                    u64::from(family.frustum_growth),
                )
            });
            let fits = if shrinks {
                // Between the start limit and the cap: one start per frame (a merge's walls
                // show before its children leave, so a burst of them would carry the count over
                // the cap). Over the cap already (a sudden turn): every merge, to recover as
                // fast as possible.
                resident_over || eye > max_frustum || eye + growth <= start_limit || !recovering
            } else {
                ahead + growth <= start_limit
            };
            if shrinks && eye + growth > start_limit {
                recovering = true;
            }
            if !fits {
                self.limited(LimitCause::StartFrustum);
                continue;
            }
            let cost = self.family_cost(f);
            if reserved + cost > cap {
                continue;
            }
            reserved += cost;
            ahead += growth;
            eye += growth;
            self.start(f);
            open += 1;
            started += u32::from(!unseen);
            // Instant ramps end in the frame they start.
            if self
                .family(f)
                .and_then(|family| family.ramp)
                .is_some_and(|ramp| ramp.ended(clock))
            {
                self.finish(f);
                open -= 1;
            }
        }
        self.reserved = reserved;
        // Bootstrapping grids are done once every cut leaf has been ready once.
        for g in 0..self.grids.len() {
            if self.grids[g].bootstrap && self.bootstrap_done(g) {
                self.grids[g].bootstrap = false;
            }
        }
    }

    /// True when every cut leaf of grid slot `g` is ready: current, and held and resident if it
    /// draws.
    fn bootstrap_done(&self, g: usize) -> bool {
        let mut stack: Vec<u32> = self.grids[g]
            .roots
            .iter()
            .copied()
            .filter(|&r| r != NONE)
            .collect();
        if stack.is_empty() {
            return false;
        }
        while let Some(n) = stack.pop() {
            let node = self.tree.node(n);
            if node.split {
                if let Some(children) = self.tree.children(n) {
                    stack.extend(children);
                }
                continue;
            }
            if !node.is_current() {
                return false;
            }
            let draws =
                node.is_meshed() || (node.is_dormant() && !self.mask_rule(n, NONE).is_empty());
            if draws && !(node.sink.is_some() && node.resident) {
                return false;
            }
        }
        true
    }

    /// Step 7: the displays of dirty nodes (§5.3 recomputation).
    fn walls_step(&mut self) {
        let frame = self.frame;
        let cap = self.config.max_sink_ops;
        // Walls-only chunks that no longer need to be held.
        let held = self.held.clone();
        for n in held {
            let node = self.tree.node(n);
            if !node.is_dormant() || node.removing || node.keep_frame == frame || node.group != 0 {
                continue;
            }
            let role = self.role(n, NONE);
            let in_ramp = matches!(role, Role::Parent(_) | Role::Child(_));
            if in_ramp {
                continue;
            }
            if !role.is_in() || self.mask_rule(n, NONE).is_empty() {
                self.schedule_dormant_removal(n);
            }
        }
        if self.lag_heat && !self.held.is_empty() {
            for _ in 0..HEAT_REFRESH.min(self.held.len()) {
                self.heat_cursor = (self.heat_cursor + 1) % self.held.len();
                let n = self.held[self.heat_cursor];
                self.mark_dirty(n);
            }
        }
        let dirty = core::mem::take(&mut self.dirty);
        // Units first: their operations were reserved.
        let (units, soft): (Vec<u32>, Vec<u32>) = dirty
            .into_iter()
            .partition(|&n| self.tree.node(n).unit_frame == frame);
        // A wall mask or a fade that differs from the rule is never left for a later frame: I10
        // and I9 hold in every frame, and a mask that waits is a crack or a sliver on screen
        // for as long as it waits. Only what no invariant needs waits for room under the
        // cap of sink operations: a display that differs in its debug value alone (the lag
        // heat). Inserts and replacements take what is left of the cap in `emit`.
        //
        // The cap used to hold back every display change outside this frame's units. A frame
        // that accepts many results at once (a Deterministic or Inline settle drains all of
        // them, a bootstrapping grid learns hundreds of classes per frame) then left some
        // hundred masks stale for a frame: `validate()` found walls that the rule no longer
        // asks for and, worse, walls it asks for that were not shown yet (I10, gate A1).
        let mut ops = self.reserved + self.removals.len() as u32;
        let mut deferred = Vec::new();
        for (unit, list) in [(true, units), (false, soft)] {
            for n in list {
                let node = self.tree.node_mut(n);
                node.dirty = false;
                if !node.alive || node.removing {
                    continue;
                }
                let has_item = node.sink.is_some();
                let role = self.role(n, NONE);
                if has_item {
                    let display = self.desired_display(n);
                    let node = self.tree.node(n);
                    if !unit
                        && ops >= cap
                        && display.walls == node.shown.walls
                        && display.fade == node.shown.fade
                    {
                        if display != node.shown {
                            deferred.push(n);
                        }
                        continue;
                    }
                    let walls_only = node.is_dormant() && role.is_in();
                    if walls_only
                        && display.walls.is_empty()
                        && node.keep_frame != frame
                        && !matches!(role, Role::Parent(_) | Role::Child(_))
                    {
                        self.schedule_dormant_removal(n);
                        ops += 1;
                    } else if display != node.shown {
                        self.display_queue.push((n, display));
                        ops += 1;
                    }
                } else if role.is_in() {
                    let node = self.tree.node(n);
                    if !node.is_current() {
                        continue;
                    }
                    let walls_needed = node.is_dormant() && !self.mask_rule(n, NONE).is_empty();
                    let node = self.tree.node(n);
                    match &node.content {
                        Content::Held { .. } if node.is_meshed() || walls_needed => {
                            self.insert_queue.push((0, n));
                        }
                        Content::Lazy | Content::Cached { .. } if walls_needed => {
                            self.report.dormant_pending += 1;
                            self.want(n);
                        }
                        Content::Cached { .. } if node.is_meshed() => {
                            self.want(n);
                        }
                        _ => {}
                    }
                }
            }
        }
        for n in deferred {
            self.mark_dirty(n);
        }
    }

    /// Step 8: sink operations within the per-frame caps. Removals and display changes were
    /// budgeted by steps 6 and 7; replaces and inserts take what is left.
    fn emit(&mut self, sink: &mut dyn RenderSink<M>, produce: &mut dyn Produce<M>) {
        let cap = self.config.max_sink_ops;
        let mut ops = self.ops_used;
        // Removals.
        let removals = core::mem::take(&mut self.removals);
        for n in removals {
            let Some(id) = self.tree.node(n).sink else {
                continue;
            };
            sink.remove(id);
            ops += 1;
            self.note_removed(n, produce);
        }
        // Display changes.
        let displays = core::mem::take(&mut self.display_queue);
        for (n, display) in displays {
            let Some(id) = self.tree.node(n).sink else {
                continue;
            };
            sink.set_display(id, display);
            self.tree.node_mut(n).shown = display;
            ops += 1;
        }
        // New meshes of hidden members.
        let replaces = core::mem::take(&mut self.replace_queue);
        let mut later = Vec::new();
        for n in replaces {
            let node = self.tree.node(n);
            let (Some(id), Content::Held { mesh, bytes, .. }) = (node.sink, &node.content) else {
                continue;
            };
            if ops >= cap {
                later.push(n);
                continue;
            }
            let (mesh, bytes) = (mesh.clone(), *bytes);
            ops += 1;
            match sink.replace(id, mesh) {
                Ok(()) => {
                    self.report.upload_bytes += bytes;
                    let node = self.tree.node_mut(n);
                    node.resident = false;
                    node.sink_bytes = bytes;
                    self.pending_resident.push(n);
                }
                Err(refusal) => {
                    self.refused(refusal.mesh, produce);
                    later.push(n);
                }
            }
        }
        self.replace_queue = later;
        // Inserts, closest to completion first, within the byte budget. Shows of cut leaves that
        // do not fit are tried again next frame (families queue theirs every frame anyway).
        let mut queue = core::mem::take(&mut self.insert_queue);
        queue.sort_unstable();
        let mut seen: Vec<u32> = Vec::with_capacity(queue.len());
        let mut stop = false;
        for (_, n) in queue {
            if seen.contains(&n) {
                continue;
            }
            seen.push(n);
            let node = self.tree.node(n);
            if node.sink.is_some() || !node.alive || !node.is_current() {
                continue;
            }
            let Content::Held { mesh, bytes, .. } = &node.content else {
                continue;
            };
            let bytes = *bytes;
            if self.resident_count >= self.config.max_resident {
                self.report.budget_limited = true;
                self.stats.limit_causes[LimitCause::InsertCap as usize] += 1;
                stop = true;
            }
            if ops >= cap
                || (self.bytes_used > 0
                    && self.bytes_used + bytes > self.config.upload_bytes_per_frame)
            {
                stop = true;
            }
            if stop {
                if self.role(n, NONE).is_in() {
                    self.mark_dirty(n);
                }
                continue;
            }
            let mesh = mesh.clone();
            let key = ChunkKey::new(self.grids[usize::from(node.grid)].desc.grid, node.key);
            let display = self.desired_display(n);
            ops += 1;
            match sink.insert(key, mesh, display) {
                Ok(id) => {
                    self.bytes_used += bytes;
                    self.report.upload_bytes += bytes;
                    let node = self.tree.node_mut(n);
                    node.sink = Some(id);
                    node.resident = false;
                    node.shown = display;
                    node.sink_bytes = bytes;
                    self.note_held(n);
                    self.pending_resident.push(n);
                }
                Err(refusal) => {
                    self.refused(refusal.mesh, produce);
                    stop = true;
                    if self.role(n, NONE).is_in() {
                        self.mark_dirty(n);
                    }
                }
            }
        }
        self.ops_used = ops;
        self.report.sink_ops = ops;
    }

    fn refused(&mut self, mesh: M, produce: &mut dyn Produce<M>) {
        self.report.refusals += 1;
        self.stats.refusals += 1;
        self.limited(LimitCause::SinkRefusal);
        if (self.bytes_of)(&mesh) > BIG_DROP_BYTES {
            produce.defer_drop(Box::new(mesh));
        }
    }

    /// Step 10: housekeeping, counts and statistics.
    fn end_frame(&mut self, produce: &mut dyn Produce<M>) {
        for (key, entry) in self.pending_keep.drain(..) {
            produce.keep(key, entry);
        }
        self.sweep(produce);
        self.count();
        self.production = produce.stats();
        let p = self.production;
        self.report.nodes = self.tree.live;
        self.report.resident = self.resident_count;
        self.report.open_families = self
            .family_order
            .iter()
            .filter(|&&f| self.is_ramping(f))
            .count() as u32;
        self.report.preparing_families = self.family_order.len() as u32 - self.report.open_families;
        self.report.queued = p.queued;
        self.report.running = p.running;
        let s = &mut self.stats;
        s.completed = p.completed;
        s.non_empty = p.non_empty;
        s.void_job = p.void_job;
        s.dormant = p.dormant;
        s.failed = p.failed;
        s.disk_hits = p.disk_hits;
        s.disk_misses = p.disk_misses;
        s.disk_corrupt = p.disk_corrupt;
        s.disk_writes_dropped = p.disk_writes_dropped;
        s.job_ms_p50 = f64::from(p.job_ms_p50);
        s.job_ms_p99 = f64::from(p.job_ms_p99);
        s.cancelled = s.cancelled.max(p.cancelled);
        s.chunks_per_s = self.rate.record(self.clock_ms, self.accepted_non_empty);
        if self.report.budget_limited {
            s.budget_limited_frames += 1;
        }
        if self.frame.is_multiple_of(30)
            && let Some((p50, p99, max)) = self.refine.summary()
        {
            self.stats.refine_ms_p50 = p50;
            self.stats.refine_ms_p99 = p99;
            self.stats.refine_ms_max = max;
            let (all, lagging, lagging_p99) = self.refine.positive();
            self.stats.refinements = all;
            self.stats.refinements_lagging = lagging;
            self.stats.refine_ms_lagging_p99 = lagging_p99;
        }
        if self.activity || self.report.sink_ops > 0 {
            self.change_frame = self.frame;
        }
        self.report.settled = self.is_settled();
        if matches!(self.mode, StreamMode::Deterministic { .. }) || self.validate_frames {
            if let Err(error) = self.validate() {
                log::warn!(
                    "cp-stream: invariant violated in frame {}: {error}",
                    self.frame
                );
                self.stats.invariant_failures += 1;
            }
            // Every 64th frame, or the first frame after it whose walk is complete (a walk that
            // spans frames cannot be compared before it ends).
            if self.frame.is_multiple_of(WALK_CHECK_EVERY) {
                self.walk.check_due = true;
            }
            if self.walk.check_due && self.walk.complete && !self.walk.full {
                self.walk.check_due = false;
                self.stats.walk_checks += 1;
                if let Err(error) = self.check_walk() {
                    log::warn!(
                        "cp-stream: the incremental walk differs from a full walk in frame {}:                          {error}",
                        self.frame
                    );
                    self.stats.walk_mismatches += 1;
                }
            }
        }
    }

    /// Frees subtrees nobody used for `node_ttl_frames` (§7.10).
    fn sweep(&mut self, produce: &mut dyn Produce<M>) {
        let len = self.tree.nodes.len() as u32;
        if len == 0 {
            return;
        }
        let ttl = u64::from(self.config.node_ttl_frames);
        for _ in 0..TTL_SWEEP.min(len) {
            self.ttl_cursor = (self.ttl_cursor + 1) % len;
            let n = self.ttl_cursor;
            let node = self.tree.node(n);
            if !node.alive || node.split || node.family != NONE || node.children == NONE {
                continue;
            }
            let Some(children) = self.tree.children(n) else {
                continue;
            };
            let unused = children.iter().all(|&c| {
                let child = self.tree.node(c);
                child.last_used + ttl < self.frame
                    && child.sink.is_none()
                    && child.family == NONE
                    && child.group == 0
                    && !child.wanted
                    && !child.in_cut
            });
            if !unused || self.tree.subtree_has_sink(n) || self.tree.subtree_has_family(n) {
                continue;
            }
            for c in children {
                self.free_below(c, produce);
            }
            let grid_id = self.grids[usize::from(self.tree.node(n).grid)].desc.grid;
            let mut keep = Vec::new();
            self.tree.free_children(n, &mut |key, rev, class, content| {
                if let Content::Held {
                    mesh,
                    summary,
                    bytes,
                } = content
                {
                    keep.push((key, rev, class, mesh, summary, bytes));
                }
            });
            for (key, rev, class, mesh, summary, bytes) in keep {
                // The node's class goes with its mesh: a fetch installs the class it finds, and
                // an opaque chunk believed Mixed would turn its neighbours' walls on (§5.3).
                produce.keep(
                    ChunkKey::new(grid_id, key),
                    CachedMesh {
                        revision: rev,
                        class: class.unwrap_or(NodeClass::Mixed),
                        mesh,
                        summary,
                        bytes,
                    },
                );
            }
            self.tree.subtree_next[n as usize] = self.tree.node(n).next_check;
        }
        self.purge_lists();
    }

    /// True when the drawn cut is the wanted one and nothing is in flight (§7.12 Settle). The
    /// skyline gain is part of the metric and its nodes come from the drawn leaves every 8th
    /// frame, so the wanted cut is known only after a skyline pass that followed the last change.
    pub(crate) fn is_settled(&self) -> bool {
        let p = self.production;
        let skylines = self.config.skyline_gain > 1.0 && self.pressure.skyline_on();
        (!skylines || self.skyline_frame > self.change_frame)
            && self.family_order.is_empty()
            && self.groups.is_empty()
            && self.last_wanted == 0
            && p.queued == 0
            && p.running == 0
            && p.undrained == 0
            && p.groups == 0
            && self.pending_resident.is_empty()
            && self.insert_queue.is_empty()
            && self.replace_queue.is_empty()
            && self.walk.complete
            && !self.walk.full
            && self
                .grids
                .iter()
                .all(|g| !g.bootstrap || g.views.is_empty())
            && self.report.dormant_pending == 0
            && !self.activity
    }

    /// Sets this frame's `budget_limited` and counts its cause.
    pub(crate) fn limited(&mut self, cause: LimitCause) {
        self.report.budget_limited = true;
        self.stats.limit_causes[cause as usize] += 1;
    }

    /// The conditions of [`Self::is_settled`] that do not hold now, by name (diagnostics of a
    /// settle that does not end).
    pub(crate) fn settle_blockers(&self) -> Vec<&'static str> {
        let p = self.production;
        let skylines = self.config.skyline_gain > 1.0 && self.pressure.skyline_on();
        let checks = [
            (
                !skylines || self.skyline_frame > self.change_frame,
                "skyline pass",
            ),
            (self.family_order.is_empty(), "families"),
            (self.groups.is_empty(), "edit groups"),
            (self.last_wanted == 0, "wanted transitions"),
            (p.queued == 0, "queued requests"),
            (p.running == 0, "running requests"),
            (p.undrained == 0, "undrained results"),
            (p.groups == 0, "producer groups"),
            (self.pending_resident.is_empty(), "pending residency"),
            (self.insert_queue.is_empty(), "inserts"),
            (self.replace_queue.is_empty(), "replacements"),
            (self.walk.complete, "walk incomplete"),
            (!self.walk.full, "full walk pending"),
            (
                self.grids
                    .iter()
                    .all(|g| !g.bootstrap || g.views.is_empty()),
                "bootstrap",
            ),
            (self.report.dormant_pending == 0, "dormant walls pending"),
            (!self.activity, "activity"),
        ];
        checks
            .iter()
            .filter(|(holds, _)| !holds)
            .map(|&(_, name)| name)
            .collect()
    }

    fn set_mode(&mut self, mode: StreamMode, produce: &mut dyn Produce<M>) {
        if self.mode != mode {
            self.mode = mode;
            self.config.mode = mode;
            produce.set_mode(mode);
            self.walk.full = true;
        }
    }

    fn shutdown(&mut self, sink: &mut dyn RenderSink<M>, produce: &mut dyn Produce<M>) {
        for g in 0..self.grids.len() {
            self.clear_grid(g, sink, produce);
        }
        produce.shutdown();
    }

    /// The family slot of `id`, if open.
    pub(crate) fn family_slot(&self, id: FamilyId) -> Option<u32> {
        self.family_order
            .iter()
            .copied()
            .find(|&f| self.family(f).is_some_and(|family| family.id == id))
    }
}

/// The render residency of every streamed grid (STREAMING.md §3.5).
///
/// One instance per client. [`Streamer::update`] runs once per frame on the frame thread,
/// before `VoxelRenderer::render`, and makes every sink call. It never blocks in Realtime mode
/// (I8): generation, meshing and disk work run on the production side.
pub struct Streamer<B: MeshBackend> {
    core: Core<B::Mesh>,
    producer: Box<dyn Produce<B::Mesh>>,
    _backend: PhantomData<fn() -> B>,
}

impl<B: MeshBackend> fmt::Debug for Streamer<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Streamer")
            .field("grids", &self.core.grids.len())
            .field("nodes", &self.core.tree.live)
            .field("resident", &self.core.resident_count)
            .field("mode", &self.core.mode)
            .finish_non_exhaustive()
    }
}

impl<B: MeshBackend> Streamer<B> {
    /// A streamer with the production side of `src/produce/` (WP-E): its pump jobs run on
    /// `jobs`, `backend` prepares meshes on the workers.
    ///
    /// # Errors
    /// [`StreamError::InvalidConfig`] for a config out of range, [`StreamError::Disk`] when the
    /// disk cache cannot be opened.
    pub fn new(
        config: StreamConfig,
        jobs: cp_jobs::JobSpawner,
        backend: Arc<B>,
        tables: StreamTables,
    ) -> Result<Self, StreamError> {
        config.validate()?;
        let producer = crate::produce::Producer::<B>::new(&config, jobs, backend, tables.clone())?;
        Self::with_producer(config, Box::new(producer), tables)
    }

    /// A streamer driven by any implementation of the internal seam (tests use a mock).
    ///
    /// # Errors
    /// [`StreamError::InvalidConfig`] for a config out of range.
    #[doc(hidden)]
    pub fn with_producer(
        config: StreamConfig,
        mut producer: Box<dyn Produce<B::Mesh>>,
        tables: StreamTables,
    ) -> Result<Self, StreamError> {
        config.validate()?;
        producer.set_mode(config.mode);
        Ok(Self {
            core: Core::new(config, tables, B::bytes),
            producer,
            _backend: PhantomData,
        })
    }

    /// Adds a grid with its first snapshot; its roots start bootstrapping (§7.6).
    ///
    /// # Errors
    /// [`StreamError::DuplicateGrid`] or [`StreamError::InvalidRoots`].
    pub fn add_grid(
        &mut self,
        desc: GridDesc,
        snapshot: &Arc<VoxelSnapshot>,
    ) -> Result<(), StreamError> {
        self.core.add_grid(desc, snapshot)
    }

    /// Changes a grid's root set; applied in the next update. Growing a set at the same level
    /// keeps the existing tree, any other change rebuilds the grid (without fades).
    ///
    /// # Errors
    /// [`StreamError::UnknownGrid`] or [`StreamError::InvalidRoots`].
    pub fn set_roots(&mut self, grid: GridId, roots: RootSet) -> Result<(), StreamError> {
        if self.core.grid_slot(grid).is_none() {
            return Err(StreamError::UnknownGrid(grid));
        }
        if !roots.is_valid() {
            return Err(StreamError::InvalidRoots);
        }
        self.core.pending_roots.push((grid, roots));
        Ok(())
    }

    /// Removes a grid and all its chunks from the sink at once.
    pub fn remove_grid(&mut self, grid: GridId, sink: &mut dyn RenderSink<B::Mesh>) {
        self.core.remove_grid(grid, sink, self.producer.as_mut());
    }

    /// The frame-thread update (§7.1): call once per frame, before `VoxelRenderer::render`.
    /// Every sink call happens here. A second call with the same frame index only applies the
    /// cuts set by [`Streamer::force_cut`].
    pub fn update(
        &mut self,
        frame: &StreamFrame<'_>,
        sink: &mut dyn RenderSink<B::Mesh>,
    ) -> FrameReport {
        self.core.update(frame, sink, self.producer.as_mut())
    }

    /// Opt in to the E5 one-degree telescope demand (LICHT §10 C10).
    /// Request at most two pixels per cell at nominal bias on this one
    /// frustum and grid. The usual admission limits and fades still apply.
    /// Pass `None` on leaving that eyepiece, including on entry to the map.
    pub fn set_eyepiece_detail(&mut self, target: Option<(GridId, crate::ViewId)>) {
        if self.core.eyepiece != target {
            self.core.eyepiece = target;
            // Same camera, different split distances: previously accumulated
            // travel slack no longer describes the target cut.
            self.core.walk.full = true;
        }
    }

    /// Opt in to E5's return from the telescope (U20): `true` while a telescope is displayed
    /// instead of the Primary. Its selection is the ordinary one until it closes. After that
    /// the nodes the Primary had split keep their merge threshold for a while, as if the
    /// telescope's pressure levers had never merged them. All caps and levers still apply.
    pub fn set_primary_aside(&mut self, aside: bool) {
        self.core.set_aside(aside);
    }

    /// Changes the scheduling mode.
    pub fn set_mode(&mut self, mode: StreamMode) {
        self.core.set_mode(mode, self.producer.as_mut());
    }

    /// The current mode.
    #[must_use]
    pub fn mode(&self) -> StreamMode {
        self.core.mode
    }

    /// True when no request is queued or running, no ramp runs, the wanted cut is drawn and no
    /// upload is pending (§7.12).
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.core.is_settled()
    }

    /// The conditions of [`Self::is_settled`] that do not hold now, by name: what a settle that
    /// does not end is waiting for (diagnostics only).
    #[must_use]
    pub fn settle_blockers(&self) -> Vec<&'static str> {
        self.core.settle_blockers()
    }

    /// Checks the invariants of §7.1 step 10 (coverage I9, drawn ⇒ ready, masks I10, families,
    /// caps I7).
    ///
    /// # Errors
    /// The first violation found.
    pub fn validate(&self) -> Result<(), InvariantError> {
        self.core.validate()
    }

    /// Compares the incremental walk's decisions with a full walk (§7.5): `Ok` when every node
    /// that is not due decides as a fresh evaluation does.
    ///
    /// # Errors
    /// The first node that decides differently.
    pub fn check_walk(&self) -> Result<(), InvariantError> {
        self.core.check_walk()
    }

    /// Cumulative statistics.
    #[must_use]
    pub fn stats(&self) -> &StreamStats {
        &self.core.stats
    }

    /// The content tables the streamer was created with.
    #[must_use]
    pub fn tables(&self) -> &StreamTables {
        &self.core.tables
    }

    /// The configuration (its `mode` follows [`Streamer::set_mode`]).
    #[must_use]
    pub fn config(&self) -> &StreamConfig {
        &self.core.config
    }

    /// Shows only the parent or only the children of a fading family (Deterministic mode only,
    /// §8.7 pop probe). Takes effect at the next update of the current frame index (a repeated
    /// update) and lasts until the next frame.
    pub fn force_cut(&mut self, family: FamilyId, cut: ForcedCut) {
        if !matches!(self.core.mode, StreamMode::Deterministic { .. }) {
            log::warn!("cp-stream: force_cut ignored outside Deterministic mode");
            return;
        }
        if let Some(f) = self.core.family_slot(family) {
            self.core.forced.retain(|(g, _)| *g != f);
            self.core.forced.push((f, cut));
        }
    }

    /// Forgets the refine latency samples (`StreamStats::refine_ms_p50` and the fields after
    /// it): a benchmark calls it after its warm-up, so that the refinements of the settle and
    /// of the jump from standing to route speed do not count for the route.
    pub fn reset_refine_samples(&mut self) {
        self.core.refine.clear();
        let stats = &mut self.core.stats;
        stats.refine_ms_p50 = 0.0;
        stats.refine_ms_p99 = 0.0;
        stats.refine_ms_max = 0.0;
        stats.refinements = 0;
        stats.refinements_lagging = 0;
        stats.refine_ms_lagging_p99 = 0.0;
    }

    /// Writes the LodLag heat byte (§6.10) into the displays while that debug view is on.
    pub fn set_lag_heat(&mut self, on: bool) {
        if self.core.lag_heat != on {
            self.core.lag_heat = on;
            for n in self.core.held.clone() {
                self.core.mark_dirty(n);
            }
        }
    }

    /// Runs [`Streamer::validate`] after every update and counts failures in
    /// [`StreamStats::invariant_failures`] (always on in Deterministic mode).
    pub fn set_validate_every_frame(&mut self, on: bool) {
        self.core.validate_frames = on;
    }

    /// Removes every chunk from the sink and stops the production side.
    pub fn shutdown(&mut self, sink: &mut dyn RenderSink<B::Mesh>) {
        self.core.shutdown(sink, self.producer.as_mut());
    }

    pub(crate) fn core(&self) -> &Core<B::Mesh> {
        &self.core
    }
}

impl<M> Core<M> {
    /// Shortcut for diagnostics: the grid's id of slot `g`.
    pub(crate) fn grid_id(&self, g: usize) -> GridId {
        self.grids[g].desc.grid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::produce::tests_support::{Recorded, RecordingBackend, shaped_world, stream_tables};
    use crate::{
        GridFrame, GridView, Refusal, RefusedGroup, SinkCapacity, SinkChunk, SinkGroup, ViewDesc,
        ViewId,
    };
    use cp_core::ids::BodyId;
    use cp_core::math::{DQuat, IVec3};
    use cp_jobs::{JobSystem, WorkerPolicy};

    /// Only the upload is simulated. The streamer uses the real inline producer and mesh cache.
    struct ImmediateSink(u64);

    impl RenderSink<Recorded> for ImmediateSink {
        fn insert(
            &mut self,
            _: ChunkKey,
            _: Recorded,
            _: Display,
        ) -> Result<SinkChunk, Refusal<Recorded>> {
            self.0 += 1;
            Ok(SinkChunk(self.0))
        }

        fn replace(&mut self, _: SinkChunk, _: Recorded) -> Result<(), Refusal<Recorded>> {
            unreachable!("no edits")
        }

        fn remove(&mut self, _: SinkChunk) {}

        fn set_display(&mut self, _: SinkChunk, _: Display) {}

        fn apply_group(
            &mut self,
            _: SinkGroup<Recorded>,
        ) -> Result<Vec<SinkChunk>, RefusedGroup<Recorded>> {
            unreachable!("no edits")
        }

        fn is_resident(&self, _: SinkChunk) -> bool {
            true
        }

        fn capacity(&self) -> SinkCapacity {
            SinkCapacity {
                items_free: 8192,
                pool_free_quads: 1 << 20,
                pool_largest_free_quads: 1 << 20,
                pending_bytes: 0,
            }
        }
    }

    /// The state in which the eclipse probe of 17 December warned three times: a level-3 leaf of
    /// Heimat at `e` = 1.0729 whose shell lacks one neighbour, seen by a standing eye. Prefetch
    /// left that neighbour's mesh in the memory cache before its node existed.
    #[test]
    fn an_opaque_class_from_the_memory_cache_wakes_the_neighbours() {
        use crate::produce::tests_support::{hills_tables, hills_world};
        use crate::seam::MeshSummary;

        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "cached-shell");
        let config = StreamConfig {
            mode: StreamMode::Inline,
            ..StreamConfig::default()
        };
        let backend = Arc::new(RecordingBackend::default());
        let mut stream = Streamer::new(config, jobs.spawner(), backend, hills_tables()).unwrap();
        // Only the positions are Heimat's. The snapshot must not know the classes by itself, or
        // the cache could teach nothing.
        let snapshot = Arc::new(hills_world(7).snapshot());
        let grid = GridId::Body(BodyId(1));
        let key = LodKey::new(3, IVec3::new(-23, 2, 83));
        let last = LodKey::new(key.level, key.pos + IVec3::Z);
        assert_eq!(snapshot.quick_class(last), None);
        let roots = RootSet {
            level: key.level,
            min: key.pos - IVec3::ONE,
            max: key.pos + IVec3::ONE,
        };
        let desc = GridDesc {
            grid,
            roots,
            cache_salt: None,
            cube: None,
        };
        stream.add_grid(desc, &snapshot).unwrap();
        let view = ViewDesc {
            id: ViewId(0),
            kind: ViewKind::Primary,
            fov_y: 30_f64.to_radians(),
            aspect: 16.0 / 9.0,
            viewport_px: [1920, 1080],
            lod_bias: 1.0,
            priority_weight: 1.0,
        };
        let camera = GridView {
            view: view.id,
            eye: DVec3::new(-3_163.584_226_053_585, 1_016.282_446_365_946, 21_846.7),
            view_to_grid: DQuat::IDENTITY,
            velocity: DVec3::ZERO,
            up: DVec3::Z,
            draw: true,
        };
        let input = StreamFrame {
            frame: 133,
            clock_ms: 2217,
            taa_cut: false,
            views: &[view],
            grids: &[GridFrame {
                grid,
                snapshot: &snapshot,
                receipts: &[],
                views: &[camera],
            }],
        };
        let core = &mut stream.core;
        let producer = stream.producer.as_mut();
        core.ingest(&input, producer);
        let centre = core.find(0, key).unwrap();
        let neighbour = core.find(0, last).unwrap();
        for k in Face::ALL
            .map(|f| LodKey::new(key.level, key.pos + f.normal()))
            .into_iter()
            .chain([key])
            .filter(|&k| k != last)
        {
            let n = core.find(0, k).unwrap();
            core.tree.node_mut(n).class = Some(NodeClass::Opaque);
        }
        core.walk_step();
        assert!(core.walk.complete && core.wants_change(centre));
        assert!((core.tree.node(centre).e - 1.072_929_891_658_118_3).abs() < 1e-12);
        core.check_walk().unwrap();

        let mesh = Recorded(0);
        let entry = CachedMesh {
            revision: snapshot.revision(last),
            class: NodeClass::Opaque,
            mesh,
            summary: MeshSummary::default(),
            bytes: RecordingBackend::bytes(&mesh),
        };
        producer.keep(ChunkKey::new(grid, last), entry);
        assert!(core.fetch_cached(neighbour, producer));
        assert!(!core.walk.full, "no full walk hides the missing wake-up");
        core.walk_step();
        core.check_walk()
            .expect("the incremental walk decides as a full walk (§7.5)");
        let node = core.tree.node(centre);
        assert!(node.never_split && node.e == 0.0);
        assert!(!core.wants_change(centre));
        assert_eq!(core.report.visits, 2, "only the two affected nodes");
        // Fetching a class the node knows already wakes nobody.
        core.drop_content(neighbour);
        assert!(core.fetch_cached(neighbour, producer));
        core.walk_step();
        assert_eq!(core.report.visits, 0);
        stream.shutdown(&mut ImmediateSink(0));
    }

    // Real ingest, including the view memo and odometer. The projection is
    // UNIVERSUM §2, Thalassa from 2190 km through a one-degree eyepiece.
    fn with_telescope(
        test: impl FnOnce(
            &mut Streamer<RecordingBackend>,
            GridId,
            &mut dyn FnMut(&mut Streamer<RecordingBackend>, f64),
        ),
    ) {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "eyepiece");
        let mut stream = Streamer::new(
            StreamConfig {
                mode: StreamMode::Inline,
                ..StreamConfig::default()
            },
            jobs.spawner(),
            Arc::new(RecordingBackend::default()),
            stream_tables(),
        )
        .unwrap();
        let snapshot = Arc::new(shaped_world().snapshot());
        let grid = GridId::Body(BodyId(9));
        let root = LodKey::new(2, IVec3::new(0, 0, 7));
        stream
            .add_grid(
                GridDesc {
                    grid,
                    roots: RootSet {
                        level: root.level,
                        min: root.pos,
                        max: root.pos,
                    },
                    cache_salt: None,
                    cube: None,
                },
                &snapshot,
            )
            .unwrap();
        let eye = DVec3::new(32., 32., 2_190_000.);
        let primary = ViewDesc {
            id: ViewId(0),
            kind: ViewKind::Primary,
            fov_y: std::f64::consts::FRAC_PI_3,
            aspect: 16. / 9.,
            viewport_px: [1920, 1080],
            lod_bias: 1.5,
            priority_weight: 1.,
        };
        let primary_grid = GridView {
            view: primary.id,
            eye,
            view_to_grid: DQuat::IDENTITY,
            velocity: DVec3::ZERO,
            up: DVec3::Z,
            draw: true,
        };
        let mut frame = 0;
        let mut ingest = |s: &mut Streamer<RecordingBackend>, bias| {
            frame += 1;
            let telescope = ViewDesc {
                id: ViewId(1),
                kind: ViewKind::Frustum,
                fov_y: 1f64.to_radians(),
                lod_bias: bias,
                ..primary
            };
            let input = StreamFrame {
                frame,
                clock_ms: frame as u32 * 16,
                taa_cut: false,
                views: &[primary, telescope],
                grids: &[GridFrame {
                    grid,
                    snapshot: &snapshot,
                    receipts: &[],
                    views: &[
                        primary_grid,
                        GridView {
                            view: telescope.id,
                            ..primary_grid
                        },
                    ],
                }],
            };
            s.core.ingest(&input, s.producer.as_mut());
        };
        test(&mut stream, grid, &mut ingest);
        stream.shutdown(&mut ImmediateSink(0));
    }

    #[test]
    fn secondary_role_holds_across_the_half_edge_in_both_directions() {
        let cube = crate::CubeFrame {
            centre: DVec3::splat(21.),
            half_edge: 1000.,
        };
        let mut previous = None;
        for (height, expected) in [
            (980., false),
            (1010., false),
            (1099., false),
            (1100., true),
            (1000., true),
            (901., true),
            (900., false),
            (1080., false),
        ] {
            let eye = cube.centre - (height + cube.half_edge) * DVec3::Z;
            let role = cube.secondary(eye, previous);
            assert_eq!(role, expected, "altitude {height}");
            previous = Some(role);
        }
    }

    #[test]
    fn joint_forecast_requires_land_and_another_grid() {
        use crate::produce::tests_support::{ShapedCube, voxel_tables};
        use cp_voxel::{VoxelWorld, WorldConfig};

        let other = shaped_world().snapshot();
        let land = VoxelWorld::new(
            Arc::new(ShapedCube::land(1000)),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        )
        .snapshot();
        let steps = |grids: &[&VoxelSnapshot]| crate::Forecast::joint_steps(grids.iter().copied());
        assert_eq!(steps(&[&land]), 0);
        assert_eq!(steps(&[&other, &other]), 0);
        assert_eq!(steps(&[&other, &land]), 4);
        assert_eq!(steps(&[&land, &other]), 4);
    }

    // Use real ingestion and the admission clock. Only the cost of the
    // stationary cut is modelled, by the area law used by the jump lever.
    #[test]
    fn stationary_land_pressure_does_not_cycle_for_sixty_seconds() {
        use crate::produce::tests_support::{ShapedCube, voxel_tables};
        use cp_voxel::{VoxelWorld, WorldConfig};
        with_telescope(|s, grid, _| {
            let snapshot = Arc::new(
                VoxelWorld::new(
                    Arc::new(ShapedCube::land(1000)),
                    voxel_tables(),
                    WorldConfig::for_root_level(6),
                )
                .snapshot(),
            );
            let desc = ViewDesc {
                id: ViewId(0),
                kind: ViewKind::Primary,
                fov_y: std::f64::consts::FRAC_PI_3,
                aspect: 16. / 9.,
                viewport_px: [1920, 1080],
                lod_bias: 1.,
                priority_weight: 1.,
            };
            let pose = |s: &mut Streamer<RecordingBackend>, tick: u32, z: f64| {
                let clock_ms = tick * 50;
                let input = StreamFrame {
                    frame: tick.into(),
                    clock_ms,
                    taa_cut: false,
                    views: &[desc],
                    grids: &[GridFrame {
                        grid,
                        snapshot: &snapshot,
                        receipts: &[],
                        views: &[GridView {
                            view: desc.id,
                            eye: DVec3::Z * z,
                            view_to_grid: DQuat::IDENTITY,
                            velocity: DVec3::ZERO,
                            up: DVec3::Z,
                            draw: true,
                        }],
                    }],
                };
                s.core.clock_ms = clock_ms;
                s.core.ingest(&input, s.producer.as_mut());
                s.core.grids[0].views[0].bias
            };
            let mut changes = Vec::new();
            for tick in 1..=1200 {
                let bias = pose(s, tick, 1002.);
                let demand = 1.04 / (bias * bias);
                let fill = det::min(demand, 1.);
                let c = &mut s.core;
                c.resident_count = (fill * f64::from(c.config.max_resident)) as u32;
                c.in_frustum_count = (fill * f64::from(c.config.max_in_frustum)) as u32;
                let before = c.pressure.level;
                c.levers(demand > 1., fill, fill);
                if before != c.pressure.level {
                    changes.push((tick, c.pressure.level));
                }
            }
            assert_eq!(changes.len(), 1, "{changes:?}");
            assert_eq!(s.core.pressure.level, 1);
            s.core.mode = StreamMode::Deterministic { latency_frames: 1 };
            assert_eq!(pose(s, 1201, 1002.), 1.);
            assert!(!s.core.grids[0].views[0].land_pressure);
            s.core.mode = StreamMode::Inline;
            for tick in 1202..=1260 {
                pose(s, tick, 5000.);
                s.core.resident_count = 64;
                s.core.in_frustum_count = 30;
                s.core.levers(false, 0.1, 0.1);
            }
            assert_eq!(s.core.pressure.level, 0);
        });
    }

    fn detail(s: &Streamer<RecordingBackend>, level: u8, x: i32) -> (metric::Eval, f64) {
        let key = LodKey::new(level, IVec3::new(x, 0, -1));
        let ctx = s.core.ctx(0);
        let eval = metric::evaluate(
            &ctx,
            metric::NodeInput {
                key,
                split: false,
                skyline: false,
                occlusion_memo: None,
            },
        );
        (eval, metric::priority(&ctx, key, false).0)
    }

    #[test]
    fn eyepiece_detail_requests_two_pixels_with_the_original_frustum_and_priority() {
        with_telescope(|s, grid, ingest| {
            ingest(s, 1.);
            let (before, _) = detail(s, 7, 0);
            let outside = detail(s, 7, 12);
            assert!(before.e < 1.);
            let focal = s.core.grids[0].views[1].focal;
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            ingest(s, 1.);
            let (now, p) = detail(s, 7, 0);
            assert!(now.e > 1. && now.e < 2.);
            assert!((now.e - p).abs() < 1e-12 && (now.e - 3. * before.e).abs() < 1e-12);
            let fine = detail(s, 6, 0).0;
            assert!(fine.e < 1. && 64. * focal / 2_190_000. < 2.);
            assert_eq!(now.e_eye, before.e_eye);
            assert_eq!(outside, detail(s, 7, 12));
            assert_eq!(s.core.grids[0].views[1].focal, focal);
            assert_eq!(s.config().tau_px, 6.);
        });
    }

    #[test]
    fn eyepiece_detail_is_opt_in_for_exactly_one_grid_and_ends_on_close() {
        with_telescope(|s, grid, ingest| {
            ingest(s, 1.);
            let before = detail(s, 7, 0);
            for wrong in [(grid, ViewId(0)), (GridId::Body(BodyId(10)), ViewId(1))] {
                s.set_eyepiece_detail(Some(wrong));
                ingest(s, 1.);
                assert_eq!(before, detail(s, 7, 0));
            }
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            ingest(s, 1.);
            assert_ne!(before, detail(s, 7, 0));
            s.core.walk.full = false;
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            ingest(s, 1.);
            assert!(!s.core.walk.full);
            s.set_eyepiece_detail(None);
            ingest(s, 1.);
            assert!(s.core.walk.full);
            assert_eq!(before, detail(s, 7, 0));
        });
    }

    #[test]
    fn eyepiece_detail_stops_at_the_round_mask_inside_the_standard_frustum() {
        with_telescope(|s, grid, ingest| {
            ingest(s, 1.);
            // 6*4096 m from the axis is inside the 16:9 demand rectangle,
            // outside the visible 19.1 km radius at this distance.
            let masked = detail(s, 7, 6);
            assert!(masked.0.e > 0.5);
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            ingest(s, 1.);
            assert_eq!(detail(s, 7, 6), masked);
            assert!(detail(s, 7, 0).0.e > 1.);
        });
    }

    #[test]
    fn eyepiece_detail_rolls_off_for_closeups_without_a_body_id_exception() {
        with_telescope(|s, grid, ingest| {
            let mut projected =
                |s: &mut Streamer<RecordingBackend>, distance: f64, half_edge: f64| {
                    s.core.grids[0].desc.cube = Some(crate::CubeFrame {
                        centre: DVec3::new(32., 32., 2_190_000. - distance),
                        half_edge,
                    });
                    ingest(s, 1.);
                    detail(s, 7, 0).0.e
                };
            let base = projected(s, 109_300., 2750.);
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            // UNIVERSUM §2.5, the close-up and both whole-body projections.
            assert_eq!(projected(s, 109_300., 2750.), base);
            for distance in [2_190_000., 7_472_418.] {
                assert!((projected(s, distance, 19_000.) / base - 3.).abs() < 1e-12);
            }
            let radius = 2_190_000. * det::tan(0.5f64.to_radians());
            for (multiple, gain) in [
                (1., 3.),
                (1.25, 2.6875),
                (1.5, 2.),
                (1.75, 1.3125),
                (2., 1.),
            ] {
                assert!((projected(s, 2_190_000., radius * multiple) / base - gain).abs() < 1e-10);
            }
        });
    }

    #[test]
    fn eyepiece_detail_includes_pressure_and_bias_shift_in_the_odometer() {
        with_telescope(|s, grid, ingest| {
            s.set_eyepiece_detail(Some((grid, ViewId(1))));
            ingest(s, 1.);
            let demand = detail(s, 7, 0).0.e;
            let before = s.core.grids[0].odo.drift;
            ingest(s, 1.5);
            let expected =
                s.core.grids[0].views[1].focal * 3. * s.config().merge_factor() * (1. - 1. / 1.5)
                    / 6.;
            assert!((s.core.grids[0].odo.drift - before - expected).abs() < 1e-8);
            assert!((detail(s, 7, 0).0.e - demand / 1.5).abs() < 1e-12);
        });
    }

    #[test]
    fn fading_child_prefetches_when_crossing_point_seven_before_split() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "prefetch-crossing");
        let backend = Arc::new(RecordingBackend::default());
        let config = StreamConfig {
            mode: StreamMode::Inline,
            skyline_gain: 1.0,
            ..StreamConfig::default()
        };
        let mut stream =
            Streamer::new(config, jobs.spawner(), backend.clone(), stream_tables()).unwrap();
        let mut sink = ImmediateSink(0);
        let snapshot = Arc::new(shaped_world().snapshot());
        let grid = GridId::Body(BodyId(9));
        // One surface chunk on the cube's +Z face. Its front child spans z = 960..1024.
        let child = LodKey::new(1, IVec3::new(0, 0, 15));
        let root = child.parent().unwrap();
        let desc = GridDesc {
            grid,
            roots: RootSet {
                level: root.level,
                min: root.pos,
                max: root.pos,
            },
            cache_salt: None,
            cube: None,
        };
        stream.add_grid(desc, &snapshot).unwrap();
        let view = ViewDesc {
            id: ViewId(0),
            kind: ViewKind::Primary,
            fov_y: std::f64::consts::FRAC_PI_3,
            aspect: 16.0 / 9.0,
            viewport_px: [1920, 1080],
            lod_bias: 1.0,
            priority_weight: 1.0,
        };
        let focal = crate::view::focal_px(view.fov_y, 1080, stream.config().reference_height_px);
        let split_distance = 2.0 * focal / stream.config().tau_px;
        let mut step = |s: &mut Streamer<RecordingBackend>, error: f64| {
            let frame = s.core.frame + 1;
            let camera = GridView {
                view: view.id,
                eye: DVec3::new(32.0, 32.0, 1024.0 + split_distance / error),
                view_to_grid: DQuat::IDENTITY,
                velocity: DVec3::ZERO,
                up: DVec3::Z,
                draw: true,
            };
            let input = StreamFrame {
                frame,
                clock_ms: (frame * 1000 / 60) as u32,
                taa_cut: false,
                views: &[view],
                grids: &[GridFrame {
                    grid,
                    snapshot: &snapshot,
                    receipts: &[],
                    views: &[camera],
                }],
            };
            s.update(&input, &mut sink);
            s.validate().unwrap();
        };

        // Bootstrap outside the root's split distance, then enter it without a camera cut.
        for _ in 0..32 {
            step(&mut stream, 0.45);
            if stream.is_settled() {
                break;
            }
        }
        assert!(stream.is_settled());
        for _ in 0..32 {
            step(&mut stream, 0.69);
            if !stream.fading_families().is_empty() {
                break;
            }
        }
        // The ramp start marks its members due. Consume that visit below the threshold.
        step(&mut stream, 0.69);
        let n = stream.core.find(0, child).unwrap();
        assert!(matches!(stream.core.role(n, NONE), Role::Child(_)));
        assert!((stream.core.eval_node(n, None).0.e - 0.69).abs() < 1e-9);
        assert!(!stream.core.prefetches.contains_key(&(0, child)));

        // §7.7 requires prefetch during the ramp, well before §7.5 needs a split.
        step(&mut stream, 0.71);
        let crossing = stream.core.frame;
        assert!(matches!(stream.core.role(n, NONE), Role::Child(_)));
        assert!((stream.core.eval_node(n, None).0.e - 0.71).abs() < 1e-9);
        let request = stream.core.prefetches.get(&(0, child)).expect("prefetch");
        assert_eq!(request.frame, crossing);

        // Inline delivers at the next poll. The prefetched mesh belongs in the cache only.
        step(&mut stream, 0.71);
        assert_eq!(stream.core.prefetches[&(0, child)].frame, crossing);
        let key = backend
            .prepared()
            .into_iter()
            .find(|key| key.parent() == Some(child))
            .expect("a prefetched surface mesh");
        assert!(stream.core.find(0, key).is_none());
        let cached = stream
            .producer
            .cached(ChunkKey::new(grid, key), snapshot.revision(key));
        assert!(cached.is_some());
        stream.shutdown(&mut sink);
        jobs.shutdown();
    }
}
