//! Transitions and readiness (STREAMING.md §6.3, §7.6) and edit groups (§7.8).
//!
//! A *family* is one transition: a parent P and its eight children. A split family is admitted
//! for a cut leaf that wants to split; its children are built and inserted hidden as their meshes
//! arrive. A merge family is admitted for a split node whose children are all cut leaves; P's
//! mesh comes from the memory cache or a single build and P is inserted hidden. A family is
//! *ready* when every member that draws is resident and every walls-only node whose mask is
//! non-empty in the fade configuration (the display set with the family's ramp running) is
//! resident too. Then, in one frame, the ramps start and the masks of the fade configuration are
//! set on the members and their face-adjacent drawn nodes. At the end of the ramp the survivors
//! become Full and the others leave the sink.
//!
//! An *edit group* collects the displayed chunks that one frame's receipts made dirty; when every
//! member is built, its replaces, inserts, removes and display changes go to the sink in one
//! `apply_group` call (I11).

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::face::Face;
use cp_voxel::NodeClass;

use crate::ids::FamilyId;
use crate::octree::{Content, Failure, NONE};
use crate::seam::{BuildOutcome, CachedMesh, Produce};
use crate::sink::{FADE_LEVELS, FadeCmd, FadeRamp, FadeRole, RenderSink, SinkGroup};
use crate::stats::LimitCause;
use crate::streamer::Core;
use crate::walls::Role;

/// Kind of a family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FamilyKind {
    /// The children replace the parent.
    Split,
    /// The parent replaces the children.
    Merge,
}

/// A running ramp: the parameters every member carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ramp {
    pub ramp: FadeRamp,
    pub start_level: u8,
    pub start_ms: u32,
    pub duration_ms: u16,
}

impl Ramp {
    /// The level at `clock_ms`.
    pub(crate) fn level(&self, clock_ms: u32) -> u8 {
        crate::sink::ramp_level(
            self.ramp,
            self.start_level,
            self.start_ms,
            self.duration_ms,
            clock_ms,
        )
    }

    /// True when the ramp reached its end at `clock_ms`.
    pub(crate) fn ended(&self, clock_ms: u32) -> bool {
        match self.ramp {
            FadeRamp::Up => self.level(clock_ms) >= FADE_LEVELS,
            FadeRamp::Down => self.level(clock_ms) == 0,
        }
    }

    /// The fade a member of `role` shows.
    pub(crate) fn fade(&self, role: FadeRole) -> FadeCmd {
        FadeCmd::Ramp {
            role,
            ramp: self.ramp,
            start_level: self.start_level,
            start_ms: self.start_ms,
            duration_ms: self.duration_ms,
        }
    }
}

/// One family.
#[derive(Clone, Debug)]
pub(crate) struct Family {
    pub id: FamilyId,
    pub grid: u16,
    pub parent: u32,
    pub kind: FamilyKind,
    /// `None` while preparing.
    pub ramp: Option<Ramp>,
    /// A forced merge (caps above 100 %): fast, never reversed.
    pub forced: bool,
    /// Frame the family request (its identity with `revisions`) was first published.
    pub publish_frame: u64,
    /// Revisions of the children the family request names.
    pub revisions: [u64; 8],
    /// Members still missing at the last readiness check (closest to completion first).
    pub missing: u32,
    /// True when the last readiness check passed.
    pub ready: bool,
    /// Chunks the start of the ramp makes drawn in the Primary frustum (at the eye or the
    /// look-ahead point), from the last readiness check: members and walls-only neighbours of
    /// the fade configuration that are not drawn now.
    pub frustum_growth: u32,
}

/// One member of an edit group.
#[derive(Debug)]
pub(crate) struct GroupMember<M> {
    pub key: LodKey,
    pub rev: u64,
    pub outcome: Option<BuildOutcome<M>>,
    /// A helper, not a dirty chunk: a walls-only neighbour whose wall the group turns on, built
    /// with the group so that its mesh is shown in the same flush. Its outcome is applied only
    /// while its node still has no mesh of its own.
    pub aux: bool,
}

/// An edit group (§7.8).
#[derive(Debug)]
pub(crate) struct EditGroup<M> {
    pub id: u64,
    pub grid: u16,
    /// The frame the group was opened (the receipts' frame for edits).
    pub frame: u64,
    pub members: Vec<GroupMember<M>>,
    /// True for the group of a frame's edit receipts (I11 statistics); false for the rebuild
    /// of failed builds that the cut shows (§5.4).
    pub edit: bool,
    /// First frame the complete group waited for room under the resident cap.
    pub room_since: Option<u64>,
}

/// Frames a complete group waits for room under the resident cap before it is applied anyway
/// (a bounded overrun of I7 that forced merges then restore; an edit must not wait forever).
pub(crate) const GROUP_ROOM_WAIT_FRAMES: u64 = 60;

/// A node's state before a group attempt changed it.
struct Undo<M> {
    n: u32,
    content: Content<M>,
    content_rev: u64,
    class: Option<NodeClass>,
    solid: u32,
    subtree_empty: bool,
    failure: Option<Failure>,
    wanted: bool,
}

/// Fade duration of a family about to start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    Normal,
    Fast,
    Instant,
    /// No member is held by the sink (void nodes and walls-only chunks without a wall): the
    /// switch changes nothing on screen, so it takes no time and no ramp slot.
    Unseen,
}

/// Meshes above this many bytes are dropped on the housekeeping thread (§7.1).
pub(crate) const BIG_DROP_BYTES: u64 = 64 << 10;

impl<M: Clone + Send + 'static> Core<M> {
    // ---------------------------------------------------------------------------------------
    // Family slots
    // ---------------------------------------------------------------------------------------

    /// Family slot `f`, if open.
    pub(crate) fn family(&self, f: u32) -> Option<&Family> {
        self.families.get(f as usize).and_then(Option::as_ref)
    }

    fn family_mut(&mut self, f: u32) -> Option<&mut Family> {
        self.families.get_mut(f as usize).and_then(Option::as_mut)
    }

    fn open_family(&mut self, parent: u32, kind: FamilyKind, forced: bool) -> u32 {
        let id = FamilyId(self.next_family);
        self.next_family += 1;
        let grid = self.tree.node(parent).grid;
        let family = Family {
            id,
            grid,
            parent,
            kind,
            ramp: None,
            forced,
            publish_frame: self.frame,
            revisions: [0; 8],
            missing: u32::MAX,
            ready: false,
            frustum_growth: 0,
        };
        let slot = if let Some(slot) = self.family_free.pop() {
            self.families[slot as usize] = Some(family);
            slot
        } else {
            self.families.push(Some(family));
            (self.families.len() - 1) as u32
        };
        self.tree.node_mut(parent).family = slot;
        self.family_order.push(slot);
        self.activity = true;
        slot
    }

    fn close_family(&mut self, f: u32) {
        self.activity = true;
        if let Some(family) = self.families[f as usize].take() {
            self.tree.node_mut(family.parent).family = NONE;
            self.family_free.push(f);
            self.family_order.retain(|&g| g != f);
        }
    }

    /// The members of family `f`: the parent, then the children in child order ([`NONE`] when
    /// the children do not exist).
    pub(crate) fn members(&self, f: u32) -> [u32; 9] {
        let parent = self.family(f).map_or(NONE, |family| family.parent);
        let mut out = [NONE; 9];
        out[0] = parent;
        if parent != NONE
            && let Some(children) = self.tree.children(parent)
        {
            out[1..].copy_from_slice(&children);
        }
        out
    }

    /// True when the preparing family `f` can still start: a split's parent is a cut leaf, a
    /// merge's children are all cut leaves without families.
    pub(crate) fn family_valid(&self, f: u32) -> bool {
        let Some(family) = self.family(f) else {
            return false;
        };
        let p = family.parent;
        let node = self.tree.node(p);
        match family.kind {
            FamilyKind::Split => node.in_cut && !node.split,
            FamilyKind::Merge => {
                node.split
                    && self.tree.children(p).is_some_and(|children| {
                        children.iter().all(|&c| {
                            let child = self.tree.node(c);
                            child.in_cut && !child.split && child.family == NONE
                        })
                    })
            }
        }
    }

    /// True when the family slot `f` has a running ramp.
    pub(crate) fn is_ramping(&self, f: u32) -> bool {
        self.family(f).is_some_and(|family| family.ramp.is_some())
    }

    /// True when `n`, an ancestor or a descendant of `n` is the parent of a running ramp.
    pub(crate) fn intersects_ramp(&self, n: u32) -> bool {
        let mut a = n;
        while a != NONE {
            if self.is_ramping(self.tree.node(a).family) {
                return true;
            }
            a = self.tree.node(a).parent;
        }
        self.subtree_has_ramp(n)
    }

    fn subtree_has_ramp(&self, n: u32) -> bool {
        let Some(children) = self.tree.children(n) else {
            return false;
        };
        children
            .iter()
            .any(|&c| self.is_ramping(self.tree.node(c).family) || self.subtree_has_ramp(c))
    }

    /// The state node `n` is evaluated for: true = split (the merge threshold applies). A
    /// family parent is evaluated for the state its family moves to.
    pub(crate) fn target_split(&self, n: u32) -> bool {
        let node = self.tree.node(n);
        match self.family(node.family) {
            Some(family) => match family.ramp {
                Some(ramp) => ramp.ramp == FadeRamp::Up,
                None => family.kind == FamilyKind::Split,
            },
            None => node.split,
        }
    }

    // ---------------------------------------------------------------------------------------
    // Children and quick knowledge
    // ---------------------------------------------------------------------------------------

    /// Fills the knowledge of node `n` from the snapshot's quick queries (O(1), §3.2): Empty
    /// and subtree-empty chunks are void, quick-Opaque chunks with an opaque halo are walls-only
    /// (Lazy).
    pub(crate) fn init_quick(&mut self, n: u32) {
        let (key, grid) = {
            let node = self.tree.node(n);
            (node.key, usize::from(node.grid))
        };
        let snapshot = &self.grids[grid].snapshot;
        let subtree_empty = snapshot.quick_subtree_empty(key);
        let quick = snapshot.quick_class(key);
        let lazy = quick == Some(NodeClass::Opaque) && self.opaque_halo(grid, key);
        let node = self.tree.node_mut(n);
        let rev = node.rev;
        node.subtree_empty = subtree_empty;
        if subtree_empty || quick == Some(NodeClass::Empty) {
            node.class = Some(NodeClass::Empty);
            node.content = Content::Void;
            node.content_rev = rev;
            self.stats.void_quick += 1;
        } else if quick == Some(NodeClass::Opaque) {
            node.class = Some(NodeClass::Opaque);
            if lazy {
                node.content = Content::Lazy;
                node.content_rev = rev;
            }
        }
    }

    /// True when `key` widened by one cell lies strictly inside the shape's core and neither it
    /// nor a face neighbour carries an edit: its mesh has no regular quad (walls only, §5.4).
    fn opaque_halo(&self, grid: usize, key: LodKey) -> bool {
        let state = &self.grids[grid];
        let Some(shape) = state.shape else {
            return false;
        };
        let cell = i64::from(key.cell_size());
        let origin = key.origin_voxel().as_i64vec3();
        let extent = i64::from(key.chunk_extent());
        for axis in 0..3 {
            // Doubled centres of the halo cells −1 and 32: 2 · origin − cell, 2 · (origin +
            // extent) + cell.
            let first = 2 * origin[axis] - cell;
            let last = 2 * (origin[axis] + extent) + cell;
            if !(2 * i64::from(shape.core.min[axis]) < first
                && last < 2 * i64::from(shape.core.max[axis]))
            {
                return false;
            }
        }
        let snapshot = &state.snapshot;
        !snapshot.edited_within(key)
            && Face::ALL
                .iter()
                .all(|f| !snapshot.edited_within(LodKey::new(key.level, key.pos + f.normal())))
    }

    /// Creates the children of `p` if needed; stale children forget their content.
    pub(crate) fn ensure_children(&mut self, p: u32) {
        let (key, grid) = {
            let node = self.tree.node(p);
            (node.key, usize::from(node.grid))
        };
        if self.tree.node(p).children == NONE {
            let snapshot = &self.grids[grid].snapshot;
            let keys = key.children();
            let revs = core::array::from_fn(|i| snapshot.revision(keys[i]));
            let first = self.tree.alloc_children(p, revs, self.frame);
            for i in 0..8 {
                self.init_quick(first + i);
            }
            for i in 0..8 {
                self.make_due(first + i);
            }
        }
        if let Some(children) = self.tree.children(p) {
            for c in children {
                self.tree.node_mut(c).last_used = self.frame;
                let node = self.tree.node(c);
                if node.content.is_known() && !node.is_current() && node.sink.is_none() {
                    self.drop_content(c);
                    self.init_quick(c);
                }
            }
        }
    }

    /// Replaces the content of `n` by Unknown, sending a held mesh to the memory cache.
    pub(crate) fn drop_content(&mut self, n: u32) {
        let node = self.tree.node_mut(n);
        let content = core::mem::replace(&mut node.content, Content::Unknown);
        let (key, rev, class, grid) = (node.key, node.content_rev, node.class, node.grid);
        if let Content::Held {
            mesh,
            summary,
            bytes,
        } = content
        {
            let grid_id = self.grids[usize::from(grid)].desc.grid;
            self.pending_keep.push((
                ChunkKey::new(grid_id, key),
                CachedMesh {
                    revision: rev,
                    class: class.unwrap_or(NodeClass::Mixed),
                    mesh,
                    summary,
                    bytes,
                },
            ));
        }
    }

    /// Takes the mesh of `n` from the memory cache when its content is not held at the current
    /// revision; true on a hit. Current `Cached` content whose entry was evicted becomes
    /// Unknown (it must be built again).
    pub(crate) fn fetch_cached(&mut self, n: u32, produce: &mut dyn Produce<M>) -> bool {
        self.fetch_cached_with(n, produce, true)
    }

    /// [`Core::fetch_cached`]; `forget_evicted` false keeps evicted `Cached` content as it is
    /// (for display-set nodes, which the caller builds otherwise: a cut leaf never shows Unknown
    /// content).
    pub(crate) fn fetch_cached_with(
        &mut self,
        n: u32,
        produce: &mut dyn Produce<M>,
        forget_evicted: bool,
    ) -> bool {
        let node = self.tree.node(n);
        let cached = matches!(node.content, Content::Cached { .. });
        if node.is_current() && !cached {
            return false;
        }
        if node.sink.is_some() || node.group != 0 {
            return false;
        }
        let key = ChunkKey::new(self.grids[usize::from(node.grid)].desc.grid, node.key);
        let rev = node.rev;
        let Some(entry) = produce.cached(key, rev) else {
            if forget_evicted && cached && node.is_current() {
                // Evicted: the mesh must be built again.
                self.tree.node_mut(n).content = Content::Unknown;
            }
            return false;
        };
        let node = self.tree.node_mut(n);
        // Level zero never splits, regardless of the six neighbouring classes.
        let learned_opaque =
            node.key.level > 0 && !node.is_opaque() && entry.class == NodeClass::Opaque;
        node.class = Some(entry.class);
        node.solid = entry.summary.solid_faces;
        node.content = Content::Held {
            mesh: entry.mesh,
            summary: entry.summary,
            bytes: entry.bytes,
        };
        node.content_rev = rev;
        node.failure = None;
        self.stats.mem_hits += 1;
        // A prefetch can reach the cache before this node exists. Its first
        // opaque result has the same selection dependencies as a fresh build.
        if learned_opaque {
            self.class_due(n);
        }
        true
    }

    // ---------------------------------------------------------------------------------------
    // Admission
    // ---------------------------------------------------------------------------------------

    /// Opens a split family for the cut leaf `p`.
    pub(crate) fn admit_split(&mut self, p: u32, produce: &mut dyn Produce<M>) -> u32 {
        self.ensure_children(p);
        let f = self.open_family(p, FamilyKind::Split, false);
        if let Some(children) = self.tree.children(p) {
            for c in children {
                self.fetch_cached(c, produce);
            }
            let revisions = children.map(|c| self.tree.node(c).rev);
            if let Some(family) = self.family_mut(f) {
                family.revisions = revisions;
            }
        }
        self.make_due(p);
        f
    }

    /// Opens a merge family for the split node `p` (forced: caps above 100 %).
    pub(crate) fn admit_merge(
        &mut self,
        p: u32,
        forced: bool,
        produce: &mut dyn Produce<M>,
    ) -> u32 {
        let f = self.open_family(p, FamilyKind::Merge, forced);
        let node = self.tree.node(p);
        if (!node.is_current() || matches!(node.content, Content::Cached { .. }))
            && !self.fetch_cached(p, produce)
            && !self.tree.node(p).is_current()
        {
            self.drop_content(p);
            self.init_quick(p);
        }
        self.make_due(p);
        f
    }

    // ---------------------------------------------------------------------------------------
    // Readiness
    // ---------------------------------------------------------------------------------------

    /// Checks family `f`: flags what must be built, queues hidden inserts and reports
    /// readiness (§7.6).
    pub(crate) fn check_ready(&mut self, f: u32, produce: &mut dyn Produce<M>) -> bool {
        let Some(family) = self.family(f) else {
            return false;
        };
        let (p, kind) = (family.parent, family.kind);
        let members = self.members(f);
        let mut missing = 0_u32;
        let (incoming, outgoing) = match kind {
            FamilyKind::Split => (&members[1..], &members[..1]),
            FamilyKind::Merge => (&members[..1], &members[1..]),
        };
        if members[1..].contains(&NONE) {
            return false;
        }
        let mut inserts: Vec<u32> = Vec::new();
        let mut growth = 0_u32;
        let g = usize::from(self.tree.node(p).grid);
        for &m in incoming {
            self.tree.node_mut(m).last_used = self.frame;
            self.fetch_cached(m, produce);
            if !self.tree.node(m).is_current() {
                missing += 1;
                if kind == FamilyKind::Merge {
                    self.want(m);
                }
                continue;
            }
            let node = self.tree.node(m);
            let needs = self.needs_mesh_during_ramp(m, f);
            if needs && self.in_primary_frustum(g, node.key) {
                // Hidden or not inserted yet: drawn once the ramp starts.
                growth += 1;
            }
            if needs && !self.hold(m, &mut inserts, produce) {
                missing += 1;
            }
        }
        // The outgoing cut owns thresholds during the ramp too. A bootstrap leaf may still
        // be uploading, including a walls-only leaf with a non-empty mask (§5.4, §7.6).
        for &m in outgoing {
            self.tree.node_mut(m).last_used = self.frame;
            let node = self.tree.node(m);
            // An edit group retains the displayed revision until its atomic swap. A merge
            // may have to free room for that group.
            if !node.is_current() && node.group == 0 {
                missing += 1;
                self.want(m);
            } else if (!node.resident || node.removing)
                && self.needs_mesh_during_ramp(m, f)
                && !self.hold(m, &mut inserts, produce)
            {
                missing += 1;
            }
        }
        // Walls-only display-set members around the family whose mask turns on; only worth
        // looking at once the members themselves are there.
        if missing == 0 {
            let mut around = core::mem::take(&mut self.scratch_ready);
            around.clear();
            self.adjacent(p, f, &mut around);
            around.sort_unstable();
            around.dedup();
            let clock = self.clock_ms;
            for &m in &around {
                if !self.tree.node(m).is_dormant() || self.mask_rule(m, f).is_empty() {
                    continue;
                }
                let node = self.tree.node(m);
                let drawn = node.resident
                    && !node.shown.walls.is_empty()
                    && node.shown.fade.keeps_any(clock);
                if !drawn && self.in_primary_frustum(g, node.key) {
                    growth += 1;
                }
                if !self.hold(m, &mut inserts, produce) {
                    missing += 1;
                }
            }
            self.scratch_ready = around;
        }
        for m in inserts {
            self.insert_queue.push((missing, m));
        }
        if let Some(family) = self.family_mut(f) {
            family.missing = missing;
            family.ready = missing == 0;
            family.frustum_growth = growth;
        }
        missing == 0
    }

    fn needs_mesh_during_ramp(&self, n: u32, f: u32) -> bool {
        let node = self.tree.node(n);
        node.is_meshed() || (node.is_dormant() && !self.mask_rule(n, f).is_empty())
    }

    /// Wants node `m` held and resident: true when it is. Pushes it to `inserts` when its mesh
    /// is held, flags a build otherwise.
    pub(crate) fn hold(
        &mut self,
        m: u32,
        inserts: &mut Vec<u32>,
        produce: &mut dyn Produce<M>,
    ) -> bool {
        let frame = self.frame;
        self.tree.node_mut(m).keep_frame = frame;
        self.tree.node_mut(m).last_used = frame;
        if self.tree.node(m).sink.is_none() {
            // A cut leaf keeps its summary while an evicted wall mesh is rebuilt.
            self.fetch_cached_with(m, produce, !self.role(m, NONE).is_in());
        }
        let node = self.tree.node(m);
        match (node.sink, node.resident) {
            (Some(_), resident) => resident && !node.removing,
            (None, _) => {
                if matches!(node.content, Content::Held { .. }) && node.is_current() {
                    inserts.push(m);
                } else {
                    self.want(m);
                }
                false
            }
        }
    }

    // ---------------------------------------------------------------------------------------
    // Ramps
    // ---------------------------------------------------------------------------------------

    /// Sink operations a start or end of family `f` costs at most: two per held member (a
    /// display and a removal) and one per held node around it.
    pub(crate) fn family_cost(&mut self, f: u32) -> u32 {
        let members = self.members(f);
        let mut cost = 0;
        for &m in &members {
            if m != NONE && self.tree.node(m).sink.is_some() {
                cost += 2;
            }
        }
        let mut around = core::mem::take(&mut self.scratch);
        around.clear();
        self.adjacent(members[0], f, &mut around);
        cost += around
            .iter()
            .filter(|&&m| self.tree.node(m).sink.is_some())
            .count() as u32;
        self.scratch = around;
        cost
    }

    /// The pace of family `f` if it started now (§7.6).
    pub(crate) fn pace(&self, f: u32) -> Pace {
        if self.mode.is_instant() || self.taa_cut {
            return Pace::Instant;
        }
        let Some(family) = self.family(f) else {
            return Pace::Normal;
        };
        let members = self.members(f);
        if members
            .iter()
            .all(|&m| m == NONE || self.tree.node(m).sink.is_none())
        {
            return Pace::Unseen;
        }
        if family.forced {
            return Pace::Fast;
        }
        // At the current eye (§7.6): the walk's stored e_eye lags while a leaf waits to split.
        let lagging = members
            .iter()
            .any(|&m| m != NONE && self.fresh_e_eye(m) > 1.5);
        // The desired leaves lie at least two levels below P.
        let deep = family.kind == FamilyKind::Split
            && members[1..].iter().any(|&c| {
                let node = self.tree.node(c);
                c != NONE && !node.never_split && node.e > 1.0
            });
        // The parent of a split is already seen too coarse: its refine latency runs (the leaf
        // had `e_eye > 1` at the eye and the core does not hide it). §7.6 fades fast only
        // above `e_eye` 1.5; gate A4 allows such a leaf 250 ms from its first frame with
        // `e_eye > 1` until its fade ends (99th percentile of the refinements that lagged,
        // lead decision K3), which no fade of 250 ms that starts after that frame can meet.
        // On `lowpass` these are 0.9 % of the refinements, barely late (`e_eye` at most 1.04).
        // A recorded deviation (`lib.rs`).
        let late = family.kind == FamilyKind::Split
            && members[0] != NONE
            && self.tree.node(members[0]).lag_since_ms.is_some();
        if lagging || deep || late {
            Pace::Fast
        } else {
            Pace::Normal
        }
    }

    /// Starts the ramp of the ready family `f` (§6.3, §7.6).
    pub(crate) fn start(&mut self, f: u32) {
        let Some(family) = self.family(f) else {
            return;
        };
        let (p, kind) = (family.parent, family.kind);
        let pace = self.pace(f);
        let duration_ms = match pace {
            Pace::Instant | Pace::Unseen => 0,
            Pace::Fast => self.config.fast_fade_ms,
            Pace::Normal => self.config.fade_ms,
        };
        let ramp = match kind {
            FamilyKind::Split => Ramp {
                ramp: FadeRamp::Up,
                start_level: 0,
                start_ms: self.clock_ms,
                duration_ms,
            },
            FamilyKind::Merge => Ramp {
                ramp: FadeRamp::Down,
                start_level: FADE_LEVELS,
                start_ms: self.clock_ms,
                duration_ms,
            },
        };
        if let Some(family) = self.family_mut(f) {
            family.ramp = Some(ramp);
        }
        self.activity = true;
        if kind == FamilyKind::Split {
            let node = self.tree.node_mut(p);
            node.split = true;
            node.in_cut = false;
            if let Some(children) = self.tree.children(p) {
                for c in children {
                    self.tree.node_mut(c).in_cut = true;
                }
            }
        }
        self.mark_family(f);
        for m in self.members(f) {
            if m != NONE {
                self.make_due(m);
                self.tree.node_mut(m).last_used = self.frame;
            }
        }
        if pace == Pace::Unseen {
            // Not a transition anyone can see: counted on its own, so that the shares of fast
            // fades and instant switches (gate A4) are taken of the visible ones.
            self.stats.unseen_transitions += 1;
            return;
        }
        self.report.new_transitions += 1;
        self.stats.transitions += 1;
        match pace {
            Pace::Instant => {
                self.report.instant_switches += 1;
                self.stats.instant_switches += 1;
            }
            Pace::Fast => {
                self.report.fast_fades += 1;
                self.stats.fast_fades += 1;
            }
            Pace::Normal | Pace::Unseen => {}
        }
    }

    /// Marks the members of `f` and the display-set members around it for display
    /// recomputation as part of this frame's units.
    fn mark_family(&mut self, f: u32) {
        let members = self.members(f);
        let mut around = core::mem::take(&mut self.scratch);
        around.clear();
        around.extend(members.iter().copied().filter(|&m| m != NONE));
        self.adjacent(members[0], NONE, &mut around);
        for &m in &around {
            self.tree.node_mut(m).unit_frame = self.frame;
            self.mark_dirty(m);
        }
        self.scratch = around;
    }

    /// Members of the running family `f` that keep no threshold now but would after a reversal
    /// and meet the Primary frustum (at the eye or the look-ahead point): what a reversal adds
    /// to the in-frustum count (the display set, and so every wall, stays as it is).
    pub(crate) fn reversal_growth(&self, f: u32) -> u64 {
        let clock = self.clock_ms;
        let mut growth = 0;
        for m in self.members(f) {
            if m == NONE {
                continue;
            }
            let node = self.tree.node(m);
            if node.sink.is_none() || node.shown.fade.keeps_any(clock) {
                continue;
            }
            let draws = node.is_meshed() || !node.shown.walls.is_empty();
            if draws && self.in_primary_frustum(usize::from(node.grid), node.key) {
                growth += 1;
            }
        }
        growth
    }

    /// Reverses the running ramp of `f` from its current level (§7.6).
    pub(crate) fn reverse(&mut self, f: u32) {
        let clock = self.clock_ms;
        let Some(family) = self.family_mut(f) else {
            return;
        };
        let Some(ramp) = family.ramp else {
            return;
        };
        family.ramp = Some(Ramp {
            ramp: match ramp.ramp {
                FadeRamp::Up => FadeRamp::Down,
                FadeRamp::Down => FadeRamp::Up,
            },
            start_level: ramp.level(clock),
            start_ms: clock,
            duration_ms: ramp.duration_ms,
        });
        self.activity = true;
        for m in self.members(f) {
            if m != NONE && self.tree.node(m).sink.is_some() {
                self.tree.node_mut(m).unit_frame = self.frame;
                self.mark_dirty(m);
            }
        }
        let p = self.members(f)[0];
        self.make_due(p);
    }

    /// Ends the ramp of `f` (its level reached 16 or 0): the survivors become Full, the others
    /// leave the sink.
    pub(crate) fn finish(&mut self, f: u32) {
        let Some(ramp) = self.family(f).and_then(|family| family.ramp) else {
            return;
        };
        let members = self.members(f);
        let p = members[0];
        // The same nodes border the family before and after; mark them now.
        self.mark_family(f);
        // What the members show at this clock is the ended ramp (an instant ramp that starts and
        // ends in one frame was never sent): the leaving members keep no threshold.
        for (i, &m) in members.iter().enumerate() {
            if m != NONE && self.tree.node(m).sink.is_some() {
                let role = if i == 0 {
                    FadeRole::Parent
                } else {
                    FadeRole::Child
                };
                let leaving = (i == 0) == (ramp.ramp == FadeRamp::Up);
                if leaving {
                    self.tree.node_mut(m).shown.fade = ramp.fade(role);
                }
            }
        }
        if ramp.ramp == FadeRamp::Up {
            // The refine latency of gate A4, one sample per refinement of a drawn leaf: the
            // time the leaf was seen too coarse (`e_eye > 1` until now, the end of the fade),
            // 0 when the look-ahead refined it before that. (Only the lagging refinements
            // used to be sampled; their fade alone takes the 250 ms the gate allows the 99th
            // percentile of all refinements.)
            let parent = self.tree.node(p);
            if let Some(lag) = parent.lag_since_ms {
                self.refine.push(f64::from(self.clock_ms.wrapping_sub(lag)));
                self.tree.node_mut(p).lag_since_ms = None;
            } else if parent.sink.is_some() && parent.is_meshed() {
                self.refine.push(0.0);
            }
            self.schedule_removal(p);
            let node = self.tree.node_mut(p);
            node.split = true;
            node.in_cut = false;
            for &c in &members[1..] {
                self.tree.node_mut(c).in_cut = true;
            }
        } else {
            for &c in &members[1..] {
                self.schedule_removal(c);
                self.tree.node_mut(c).in_cut = false;
            }
            let node = self.tree.node_mut(p);
            node.split = false;
            node.in_cut = true;
        }
        self.close_family(f);
        for &m in &members {
            if m != NONE {
                self.make_due(m);
            }
        }
    }

    /// Cancels the preparing family `f`: hidden members leave the sink, their meshes go to the
    /// memory cache.
    pub(crate) fn cancel(&mut self, f: u32) {
        let Some(family) = self.family(f) else {
            return;
        };
        if family.ramp.is_some() {
            return;
        }
        let members = self.members(f);
        for &m in &members {
            if m == NONE {
                continue;
            }
            if self.tree.node(m).sink.is_some() && self.role(m, NONE) == Role::Out {
                self.schedule_removal(m);
            }
            // A cut leaf keeps the build it asked for itself: the children of a cancelled
            // merge that are not built yet (a bootstrapping grid, a teleport) would otherwise
            // stay unknown for ever, with nothing left that requests them, and the grid would
            // never settle.
            if !self.tree.node(m).in_cut {
                self.tree.node_mut(m).wanted = false;
            }
        }
        self.close_family(f);
        self.make_due(members[0]);
        self.stats.cancelled += 1;
    }

    // ---------------------------------------------------------------------------------------
    // Bootstrap
    // ---------------------------------------------------------------------------------------

    /// Splits the undrawn cut leaf `p` of a bootstrapping grid at once: nothing of it is shown,
    /// so no ramp is needed (§7.6 bootstrap).
    pub(crate) fn bootstrap_split(&mut self, p: u32) {
        self.activity = true;
        self.ensure_children(p);
        let node = self.tree.node_mut(p);
        node.split = true;
        node.in_cut = false;
        node.wanted = false;
        if let Some(children) = self.tree.children(p) {
            for c in children {
                self.tree.node_mut(c).in_cut = true;
                self.mark_dirty(c);
                if !self.tree.node(c).is_current() {
                    self.want(c);
                }
            }
        }
        self.mark_around(p);
        self.make_due(p);
    }

    // ---------------------------------------------------------------------------------------
    // Edit groups
    // ---------------------------------------------------------------------------------------

    /// Applies the group at `index` of the queue if it is complete and fits; true when it was
    /// applied (it then leaves the queue).
    ///
    /// A walls-only node whose wall the group turns on and that holds no mesh blocks the group:
    /// it is taken from the memory cache or joins the group as a helper built at Interactive
    /// priority (never through the streaming queue, which may be many frames behind). A group
    /// whose inserts would carry the resident count over its cap (I7) waits, and the room it
    /// needs counts for admission and forced merges. Failed builds of the group are retried
    /// after their back-off (§5.4).
    pub(crate) fn apply_group_at(
        &mut self,
        index: usize,
        sink: &mut dyn RenderSink<M>,
        produce: &mut dyn Produce<M>,
    ) -> bool {
        let Some(group) = self.groups.get(index) else {
            return false;
        };
        if group.members.iter().any(|m| m.outcome.is_none()) {
            return false;
        }
        let grid = usize::from(group.grid);
        let grid_id = self.grids[grid].desc.grid;
        let group_id = group.id;
        // Attempt: copy every member's outcome into its node, remembering the old state.
        let mut undo: Vec<Undo<M>> = Vec::with_capacity(group.members.len());
        let mut members: Vec<u32> = Vec::with_capacity(group.members.len());
        let mut helpers: Vec<u32> = Vec::new();
        let mut failed: Vec<u32> = Vec::new();
        let attempt: Vec<(LodKey, u64, bool, BuildOutcome<M>)> = group
            .members
            .iter()
            .filter_map(|m| m.outcome.clone().map(|o| (m.key, m.rev, m.aux, o)))
            .collect();
        for (key, rev, aux, outcome) in attempt {
            let Some(n) = self.find(grid, key) else {
                continue;
            };
            let node = self.tree.node(n);
            if node.rev != rev {
                // A later receipt changed it again: a later group shows it.
                continue;
            }
            if aux
                && (node.sink.is_some()
                    || (node.is_current() && matches!(node.content, Content::Held { .. })))
            {
                // The helper got its mesh another way meanwhile.
                continue;
            }
            let is_failed = matches!(outcome, BuildOutcome::Failed(_));
            let node = self.tree.node_mut(n);
            undo.push(Undo {
                n,
                content: core::mem::replace(&mut node.content, Content::Unknown),
                content_rev: node.content_rev,
                class: node.class,
                solid: node.solid,
                subtree_empty: node.subtree_empty,
                failure: node.failure,
                wanted: node.wanted,
            });
            self.apply_outcome(n, rev, outcome, false);
            if is_failed {
                failed.push(n);
            }
            if aux {
                helpers.push(n);
            } else {
                members.push(n);
            }
        }
        // Everything whose display may change: the members and their neighbours, the helpers.
        let mut affected = Vec::new();
        for &n in &members {
            affected.push(n);
            self.adjacent(n, NONE, &mut affected);
        }
        affected.extend_from_slice(&helpers);
        affected.sort_unstable();
        affected.dedup();
        let mut sink_group: SinkGroup<M> = SinkGroup::default();
        let mut inserted = Vec::new();
        let mut removed = Vec::new();
        let mut displayed = Vec::new();
        let mut missing = false;
        let mut build: Vec<u32> = Vec::new();
        for &n in &affected {
            let role = self.role(n, NONE);
            let display = self.desired_display(n);
            let node = self.tree.node(n);
            let needs = role.is_in()
                && (node.is_meshed() || (node.is_dormant() && !display.walls.is_empty()));
            let member = members.contains(&n);
            match (node.sink, needs) {
                (None, true) => {
                    if let (Content::Held { mesh, .. }, true) = (&node.content, node.is_current()) {
                        sink_group.inserts.push((
                            ChunkKey::new(grid_id, node.key),
                            mesh.clone(),
                            display,
                        ));
                        inserted.push((n, display));
                    } else {
                        // A walls-only neighbour must be built (or fetched) first.
                        missing = true;
                        build.push(n);
                    }
                }
                (Some(id), false) => {
                    if role.is_in() || member {
                        sink_group.removes.push(id);
                        // The edit can close a neighbour's last exposed wall.
                        // Keep its old mask until the sink accepts the group.
                        removed.push((n, role.is_in().then_some(display.walls)));
                    }
                }
                (Some(id), true) => {
                    if member && let Content::Held { mesh, .. } = &node.content {
                        sink_group.replaces.push((id, mesh.clone()));
                    }
                    if display != node.shown {
                        sink_group.displays.push((id, display));
                        displayed.push((n, display));
                    }
                }
                (None, false) => {}
            }
        }
        let cost = sink_group.len() as u32;
        let fits = self.reserved == 0 || self.reserved + cost <= self.config.max_sink_ops;
        // I7: the inserts must fit under the resident cap. A group waits for room (forced
        // merges make it) at most `GROUP_ROOM_WAIT_FRAMES`.
        let growth =
            u32::try_from(inserted.len().saturating_sub(removed.len())).unwrap_or(u32::MAX);
        let mut room = growth == 0
            || u64::from(self.resident_count) + u64::from(growth)
                <= u64::from(self.config.max_resident);
        if !room && !missing {
            let frame = self.frame;
            let since = *self.groups[index].room_since.get_or_insert(frame);
            if frame.saturating_sub(since) >= GROUP_ROOM_WAIT_FRAMES {
                log::warn!(
                    "cp-stream: edit group {group_id} waited {} frames for room under the resident \
                     cap; applied over it",
                    frame - since
                );
                room = true;
            } else {
                self.group_room = self.group_room.saturating_add(growth);
                self.limited(LimitCause::GroupRoom);
            }
        }
        let applied = if missing || !fits || !room {
            None
        } else {
            let bytes: u64 = sink_group
                .inserts
                .iter()
                .map(|(_, m, _)| (self.bytes_of)(m))
                .chain(sink_group.replaces.iter().map(|(_, m)| (self.bytes_of)(m)))
                .sum();
            match sink.apply_group(sink_group) {
                Ok(ids) => Some((ids, bytes)),
                Err(refused) => {
                    self.report.refusals += 1;
                    self.stats.refusals += 1;
                    self.limited(LimitCause::SinkRefusal);
                    produce.defer_drop(Box::new(refused.group));
                    None
                }
            }
        };
        let Some((ids, bytes)) = applied else {
            // Roll back; the group is tried again next frame.
            for u in undo.into_iter().rev() {
                let node = self.tree.node_mut(u.n);
                node.content = u.content;
                node.content_rev = u.content_rev;
                node.class = u.class;
                node.solid = u.solid;
                node.subtree_empty = u.subtree_empty;
                node.failure = u.failure;
                node.wanted = u.wanted;
            }
            // Walls-only nodes that must show a wall with the group: from the memory cache, or
            // built with the group as helpers (I11).
            let mut extra: Vec<(LodKey, u64)> = Vec::new();
            for n in build {
                self.tree.node_mut(n).keep_frame = self.frame;
                if self.fetch_cached_with(n, produce, false) {
                    continue;
                }
                let node = self.tree.node(n);
                let (key, rev) = (node.key, node.rev);
                let requested = self.groups[index]
                    .members
                    .iter()
                    .any(|m| m.key == key && m.rev == rev);
                if !requested {
                    extra.push((key, rev));
                }
            }
            if !extra.is_empty() {
                let requests: Vec<_> = extra
                    .iter()
                    .map(|&(key, rev)| {
                        let mut revisions = [0; 8];
                        revisions[0] = rev;
                        self.request_for_group(grid, key, revisions)
                    })
                    .collect();
                let group = &mut self.groups[index];
                for (key, rev) in extra {
                    group.members.push(GroupMember {
                        key,
                        rev,
                        outcome: None,
                        aux: true,
                    });
                }
                group.members.sort_by_key(|m| m.key);
                produce.request_group(group_id, requests);
            }
            return false;
        };
        self.reserved += cost;
        self.ops_used += cost;
        self.report.upload_bytes += bytes;
        for ((n, display), id) in inserted.into_iter().zip(ids) {
            let bytes = self.held_bytes(n);
            let node = self.tree.node_mut(n);
            node.sink = Some(id);
            // The sink completes a group's uploads in the flush that applies it.
            node.resident = true;
            node.shown = display;
            node.sink_bytes = bytes;
            self.note_held(n);
        }
        for (n, committed_walls) in removed {
            // Inside the cut the removal itself applies the new mask (I10,
            // I11), just as for schedule_dormant_removal. Check coverage
            // against the committed content and mask at the same instant.
            if let Some(walls) = committed_walls {
                self.tree.node_mut(n).shown.walls = walls;
            }
            self.note_removed(n, produce);
        }
        for (n, display) in displayed {
            self.tree.node_mut(n).shown = display;
        }
        for &n in &members {
            let node = self.tree.node_mut(n);
            node.group = 0;
            node.pending_class = None;
            self.make_due(n);
        }
        for &n in &helpers {
            self.make_due(n);
        }
        // Failed builds are void now; they are rebuilt after their back-off (§5.4).
        for n in failed {
            if !self.failed.contains(&n) {
                self.failed.push(n);
            }
        }
        for u in undo {
            if let Content::Held { mesh, bytes, .. } = u.content
                && bytes > BIG_DROP_BYTES
            {
                produce.defer_drop(Box::new(mesh));
            }
        }
        if let Some(group) = self.groups.remove(index) {
            if group.edit {
                // Frames from the receipt to the flush that shows the group (I11: at most 2).
                let frames = self.frame.saturating_sub(group.frame);
                self.stats.group_frames_max = self.stats.group_frames_max.max(frames);
                self.report.groups_applied += 1;
                self.stats.groups_applied += 1;
            }
            for member in group.members {
                if let Some(BuildOutcome::Mesh { mesh, summary, .. }) = member.outcome
                    && u64::from(summary.quads) * 8 > BIG_DROP_BYTES
                {
                    produce.defer_drop(Box::new(mesh));
                }
            }
        }
        self.activity = true;
        true
    }

    /// Bytes of the mesh held by `n`.
    pub(crate) fn held_bytes(&self, n: u32) -> u64 {
        match &self.tree.node(n).content {
            Content::Held { bytes, .. } => *bytes,
            _ => 0,
        }
    }

    /// Applies a build outcome to node `n` at revision `rev`. `track` records failures for
    /// their retry.
    pub(crate) fn apply_outcome(
        &mut self,
        n: u32,
        rev: u64,
        outcome: BuildOutcome<M>,
        track: bool,
    ) {
        let clock = self.clock_ms;
        let bytes_of = self.bytes_of;
        let node = self.tree.node_mut(n);
        node.content_rev = rev;
        node.wanted = false;
        match outcome {
            BuildOutcome::Void {
                class,
                subtree_empty,
            } => {
                node.content = Content::Void;
                node.class = Some(class);
                node.solid = 0;
                node.subtree_empty |= subtree_empty;
                node.failure = None;
            }
            BuildOutcome::Mesh {
                class,
                mesh,
                summary,
            } => {
                let bytes = bytes_of(&mesh);
                node.solid = summary.solid_faces;
                node.content = Content::Held {
                    mesh,
                    summary,
                    bytes,
                };
                node.class = Some(class);
                node.subtree_empty = false;
                node.failure = None;
            }
            BuildOutcome::Failed(message) => {
                log::warn!("cp-stream: building {:?} failed: {message}", node.key);
                let backoff = node
                    .failure
                    .map_or(1000, |f| f.backoff_ms.saturating_mul(2).min(30_000));
                node.failure = Some(Failure {
                    retry_ms: clock.wrapping_add(backoff),
                    backoff_ms: backoff,
                });
                // Treated as void; the class is unknown (not opaque for the wall rule).
                node.content = Content::Void;
                node.class = None;
                node.solid = 0;
                if track {
                    self.failed.push(n);
                }
            }
        }
    }
}
