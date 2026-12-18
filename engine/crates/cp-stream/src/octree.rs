//! The node arena: every grid's octree below its root set (STREAMING.md §2.1 "node").
//!
//! Nodes live in one `Vec`; the eight children of a node occupy eight consecutive slots, so a
//! node stores the index of its first child only. Roots are single slots. Freed slots are reused
//! (blocks of eight for children, single slots for roots), so indices are stable while a node
//! lives and the arena never moves a node.

use cp_core::coords::LodKey;
use cp_voxel::NodeClass;

use crate::ids::SinkChunk;
use crate::metric::cell_m;
use crate::seam::MeshSummary;
use crate::sink::Display;

/// "No node" / "no family".
pub(crate) const NONE: u32 = u32::MAX;

/// The odometers of the incremental walk (STREAMING.md §7.5).
///
/// `travel` is Ω: per frame the largest eye or look-ahead movement of any view of this grid, summed, m.
/// `drift` sums per frame the largest movement of a split or merge threshold distance that bias
/// changes cause, per metre of cell size (dimensionless): a threshold of level L moves by at most
/// `2^L · Δdrift` m. A node of level L is due once [`Odometer::at`]`(L)` reaches its
/// `next_check`, so a bias ramp makes due only the nodes whose threshold it actually reaches
/// instead of requesting a full walk every frame. Both only grow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Odometer {
    /// Ω, m.
    pub travel: f64,
    /// Threshold movement per metre of cell size.
    pub drift: f64,
}

impl Odometer {
    /// The odometer of nodes of `level`: `travel + 2^level · drift`, m.
    #[inline]
    #[must_use]
    pub(crate) fn at(self, level: u8) -> f64 {
        self.travel + cell_m(level) * self.drift
    }
}

/// What a node knows about its mesh.
#[derive(Debug)]
pub(crate) enum Content<M> {
    /// Nothing built yet (or the build is stale).
    Unknown,
    /// No mesh is needed: class Empty, a mesh with no uploaded quad, or a failed build. The class
    /// is in [`Node::class`].
    Void,
    /// Quick-Opaque with an opaque halo (§5.4): walls only, the mesh is built when a wall is
    /// needed.
    Lazy,
    /// The mesh is held by the node (and a clone by the sink when it is inserted).
    Held {
        /// The prepared mesh.
        mesh: M,
        /// Its summary.
        summary: MeshSummary,
        /// `MeshBackend::bytes`.
        bytes: u64,
    },
    /// The mesh went to the memory cache (it may have been evicted since).
    Cached {
        /// Its summary.
        summary: MeshSummary,
    },
}

impl<M> Content<M> {
    /// The summary of a built mesh, if any.
    pub(crate) fn summary(&self) -> Option<&MeshSummary> {
        match self {
            Self::Held { summary, .. } | Self::Cached { summary, .. } => Some(summary),
            _ => None,
        }
    }

    /// True for content whose build is known (anything but Unknown).
    pub(crate) fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// Retry state of a failed build.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Failure {
    /// Frame clock at which the build may be requested again.
    pub retry_ms: u32,
    /// Current back-off in ms (1 s doubling to 30 s).
    pub backoff_ms: u32,
}

/// One node of a grid's octree.
///
/// The fields the walk reads in every evaluation come first and the layout is the declared
/// one (`repr(C)`): they share the node's first two cache lines. In the default layout they
/// were spread over the whole node, and with the workers' meshing filling the caches the walk
/// paid a memory access for each (gate A6).
#[derive(Debug)]
#[repr(C)]
pub(crate) struct Node<M> {
    /// The chunk.
    pub key: LodKey,
    /// Parent node, [`NONE`] for roots.
    pub parent: u32,
    /// First of the eight children, [`NONE`] when the children do not exist.
    pub children: u32,
    /// Family slot whose parent this node is, [`NONE`] if none.
    pub family: u32,
    /// A face neighbour's node that knew a class other than Opaque when the opaque shell was
    /// last looked up ([`NONE`]: none remembered). While that node still says so the shell is
    /// not looked up again (the lookup of six neighbours was 40 % of the walk's time, gate
    /// A6). Cleared with [`Self::opaque_shell`] around edited chunks.
    pub shell_block: u32,
    /// Bit i: occluded for view i of the grid at the last evaluation (the 64 m memo of §7.4).
    pub occluded: u32,
    /// Slot of the grid in the streamer's grid list.
    pub grid: u16,
    /// False for a free slot.
    pub alive: bool,
    /// Represented by its children: an established split, or the parent of a running ramp.
    pub split: bool,
    /// An established cut leaf: not split, every ancestor split.
    pub in_cut: bool,
    /// Best known class (of the shown content for displayed nodes); `None` = unknown.
    pub class: Option<NodeClass>,
    /// Known subtree-empty (quick or exact).
    pub subtree_empty: bool,
    /// Never splits (level 0, subtree-empty, inside the core, buried).
    pub never_split: bool,
    /// An evaluation found all six same-level neighbours Opaque (the first condition of the
    /// buried rule, §7.3). A fact of the generator: it holds until an edit, which the rule's
    /// override test sees. Kept so that the rule does not depend on whether the neighbours'
    /// nodes still exist (they are freed when unused), which made the incremental walk and a
    /// full walk decide differently (gate A16).
    pub opaque_shell: bool,
    /// In the cube-edge silhouette band of some view at the last evaluation.
    pub band: bool,
    /// A skyline node (§7.2).
    pub skyline: bool,
    /// In the streamer's list of nodes that wish a split or a merge.
    pub wishing: bool,
    /// The sink's handle while the node is held by the sink.
    pub sink: Option<SinkChunk>,
    /// Value of the odometer of the node's level ([`Odometer::at`]) at which the node is due
    /// again, m.
    pub next_check: f64,
    /// Error `e(N)` of the last evaluation (max over views).
    pub e: f64,
    /// `e` at the Primary eye without look-ahead and gains (lag, bands, fast fades): from the
    /// last evaluation, refreshed every frame for the drawn chunks in the Primary frustum.
    pub e_eye: f64,
    /// Frame clock at which `e_eye` first exceeded 1 while the node was a drawn leaf.
    pub lag_since_ms: Option<u32>,
    /// The solid face quadrants ([`MeshSummary::solid_faces`]) of the content the class belongs
    /// to. Kept with the class when the mesh leaves the node (cached, evicted): the walls of
    /// the node's neighbours depend on it, and they must not turn on because a mesh was
    /// evicted.
    pub solid: u32,
    /// Class change of an edit waiting for its group (displayed nodes only).
    pub pending_class: Option<NodeClass>,
    /// What is built.
    pub content: Content<M>,
    /// The revision the content was built at.
    pub content_rev: u64,
    /// The chunk's current revision in the latest snapshot.
    pub rev: u64,
    /// Back-off of a failed build.
    pub failure: Option<Failure>,
    /// Frame the current build request was first published (for the request's identity).
    pub publish_frame: u64,
    /// True while a build of this node (as a single) is wanted.
    pub wanted: bool,
    /// True once the sink reports the upload complete.
    pub resident: bool,
    /// The display last sent to the sink.
    pub shown: Display,
    /// Bytes of the mesh held by the sink.
    pub sink_bytes: u64,
    /// The display needs recomputation this frame.
    pub dirty: bool,
    /// Last frame the node was wanted, drawn, requested or referenced.
    pub last_used: u64,
    /// Edit group the node's rebuild belongs to (0 = none).
    pub group: u64,
    /// Last frame a preparing family or an edit group needed the node held.
    pub keep_frame: u64,
    /// Last frame a unit (family start or end, reversal) changed what the node shows.
    pub unit_frame: u64,
    /// Scheduled for removal from the sink in this frame.
    pub removing: bool,
    /// Index in the streamer's list of held nodes.
    pub held_slot: u32,
    /// Revision of the single request published at `publish_frame`.
    pub publish_rev: u64,
}

impl<M> Node<M> {
    fn new(key: LodKey, grid: u16, parent: u32, rev: u64, frame: u64) -> Self {
        Self {
            alive: true,
            key,
            grid,
            parent,
            children: NONE,
            split: false,
            in_cut: false,
            family: NONE,
            class: None,
            solid: 0,
            pending_class: None,
            subtree_empty: false,
            content: Content::Unknown,
            content_rev: 0,
            rev,
            failure: None,
            publish_frame: 0,
            wanted: false,
            sink: None,
            resident: false,
            shown: Display::HIDDEN,
            sink_bytes: 0,
            dirty: false,
            e: 0.0,
            e_eye: 0.0,
            next_check: f64::NEG_INFINITY,
            occluded: 0,
            never_split: false,
            opaque_shell: false,
            shell_block: NONE,
            band: false,
            skyline: false,
            last_used: frame,
            lag_since_ms: None,
            group: 0,
            keep_frame: u64::MAX,
            unit_frame: u64::MAX,
            removing: false,
            held_slot: u32::MAX,
            publish_rev: u64::MAX,
            wishing: false,
        }
    }

    /// The summary of the built mesh, if any.
    pub(crate) fn summary(&self) -> Option<&MeshSummary> {
        self.content.summary()
    }

    /// True when the content is current: known and built at the current revision. Lazy content
    /// (from the shape) and void quick classes are current by construction.
    pub(crate) fn is_current(&self) -> bool {
        self.content.is_known() && self.content_rev == self.rev
    }

    /// True for a walls-only chunk (dormant, §5.4): Lazy, or a mesh without regular quads.
    pub(crate) fn is_dormant(&self) -> bool {
        match &self.content {
            Content::Lazy => true,
            Content::Held { summary, .. } | Content::Cached { summary, .. } => {
                summary.regular_quads == 0
            }
            _ => false,
        }
    }

    /// True for content that is drawn without walls (at least one regular quad).
    pub(crate) fn is_meshed(&self) -> bool {
        self.summary().is_some_and(|s| s.regular_quads > 0)
    }

    /// The faces with uploaded walls; Lazy content may have walls on every face.
    pub(crate) fn wall_faces(&self) -> u8 {
        match &self.content {
            Content::Lazy => 0x3f,
            other => other.summary().map_or(0, |s| s.wall_faces & 0x3f),
        }
    }

    /// True when the node is known Opaque for the wall rule (§5.3 (b)).
    pub(crate) fn is_opaque(&self) -> bool {
        self.class == Some(NodeClass::Opaque)
    }

    /// The solid face quadrants of what the node shows ([`MeshSummary::solid_faces`]): all of
    /// them for an Opaque chunk and for Lazy content (quick-Opaque with an opaque halo), the
    /// ones of its last built mesh otherwise ([`Self::solid`]; none before the first build).
    pub(crate) fn solid_faces(&self) -> u32 {
        if self.is_opaque() || matches!(self.content, Content::Lazy) {
            return crate::seam::SOLID_FACES_ALL;
        }
        self.solid
    }

    /// True for void content: nothing to draw in any case.
    pub(crate) fn is_void(&self) -> bool {
        matches!(self.content, Content::Void)
    }
}

/// The arena.
#[derive(Debug)]
pub(crate) struct Tree<M> {
    /// Every slot, alive or free.
    pub nodes: Vec<Node<M>>,
    /// Per node slot, a lower bound of `next_check` over the node's subtree, compared with the
    /// odometer of the node's level: a node N of the subtree is due only if this is at most
    /// `Odometer::at(level)` (the walk keeps `subtree_next(parent) <= subtree_next(child) +
    /// 2^L(child) · drift`). Kept beside the nodes, not in them: the walk reads the bound of
    /// all eight children of every node it passes, and eight nodes span some forty cache lines
    /// where their eight bounds span one (gate A6).
    pub subtree_next: Vec<f64>,
    free_blocks: Vec<u32>,
    free_single: Vec<u32>,
    /// Number of live nodes.
    pub live: u32,
}

impl<M> Default for Tree<M> {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            subtree_next: Vec::new(),
            free_blocks: Vec::new(),
            free_single: Vec::new(),
            live: 0,
        }
    }
}

impl<M> Tree<M> {
    /// The node `n`.
    #[inline]
    pub(crate) fn node(&self, n: u32) -> &Node<M> {
        &self.nodes[n as usize]
    }

    /// The node `n`, mutably.
    #[inline]
    pub(crate) fn node_mut(&mut self, n: u32) -> &mut Node<M> {
        &mut self.nodes[n as usize]
    }

    /// Child `octant` of `n` (which must have children).
    #[inline]
    pub(crate) fn child(&self, n: u32, octant: usize) -> u32 {
        let first = self.node(n).children;
        debug_assert_ne!(first, NONE, "child of a node without children");
        first + octant as u32
    }

    /// The children of `n`, if they exist.
    #[inline]
    pub(crate) fn children(&self, n: u32) -> Option<[u32; 8]> {
        let first = self.node(n).children;
        (first != NONE).then(|| core::array::from_fn(|i| first + i as u32))
    }

    /// A new root node.
    pub(crate) fn alloc_root(&mut self, key: LodKey, grid: u16, rev: u64, frame: u64) -> u32 {
        let node = Node::new(key, grid, NONE, rev, frame);
        self.live += 1;
        if let Some(slot) = self.free_single.pop() {
            self.nodes[slot as usize] = node;
            self.subtree_next[slot as usize] = f64::NEG_INFINITY;
            slot
        } else {
            self.nodes.push(node);
            self.subtree_next.push(f64::NEG_INFINITY);
            (self.nodes.len() - 1) as u32
        }
    }

    /// Creates the eight children of `parent` (which has none) with the revisions `revs`.
    pub(crate) fn alloc_children(&mut self, parent: u32, revs: [u64; 8], frame: u64) -> u32 {
        debug_assert_eq!(self.node(parent).children, NONE);
        let (key, grid) = {
            let p = self.node(parent);
            (p.key, p.grid)
        };
        let keys = key.children();
        let first = if let Some(first) = self.free_blocks.pop() {
            for (i, child) in keys.iter().enumerate() {
                self.nodes[first as usize + i] = Node::new(*child, grid, parent, revs[i], frame);
                self.subtree_next[first as usize + i] = f64::NEG_INFINITY;
            }
            first
        } else {
            let first = self.nodes.len() as u32;
            for (i, child) in keys.iter().enumerate() {
                self.nodes
                    .push(Node::new(*child, grid, parent, revs[i], frame));
                self.subtree_next.push(f64::NEG_INFINITY);
            }
            first
        };
        self.live += 8;
        self.node_mut(parent).children = first;
        first
    }

    /// Frees the subtree below `parent` (not `parent` itself) and hands every node's key, content
    /// revision, class and content to `take` (the caller sends meshes to the cache, with their
    /// class, or to the housekeeping thread). No node of the subtree may be held by the sink or
    /// belong to a family.
    pub(crate) fn free_children(
        &mut self,
        parent: u32,
        take: &mut dyn FnMut(LodKey, u64, Option<NodeClass>, Content<M>),
    ) {
        let first = self.node(parent).children;
        if first == NONE {
            return;
        }
        let mut stack = vec![first];
        while let Some(block) = stack.pop() {
            for i in 0..8 {
                let n = block + i;
                let node = self.node_mut(n);
                debug_assert!(node.sink.is_none(), "freeing a node held by the sink");
                debug_assert_eq!(node.family, NONE, "freeing a family parent");
                if node.children != NONE {
                    stack.push(node.children);
                }
                let content = core::mem::replace(&mut node.content, Content::Unknown);
                let (key, rev, class) = (node.key, node.content_rev, node.class);
                node.alive = false;
                node.children = NONE;
                take(key, rev, class, content);
            }
            self.free_blocks.push(block);
            self.live -= 8;
        }
        self.node_mut(parent).children = NONE;
    }

    /// Frees a root that has no children left.
    pub(crate) fn free_root(&mut self, root: u32) -> Content<M> {
        let node = self.node_mut(root);
        debug_assert_eq!(node.children, NONE);
        debug_assert_eq!(node.parent, NONE);
        node.alive = false;
        let content = core::mem::replace(&mut node.content, Content::Unknown);
        self.free_single.push(root);
        self.live -= 1;
        content
    }

    /// Lowers `subtree_next` of `n` and of each ancestor to at most the odometer of its level.
    /// An ancestor already that low ends the climb: its own ancestors are low enough by the
    /// walk's invariant (see [`Tree::subtree_next`]).
    pub(crate) fn lower_subtree_next(&mut self, mut n: u32, odo: Odometer) {
        while n != NONE {
            let node = self.node(n);
            let value = odo.at(node.key.level);
            if self.subtree_next[n as usize] <= value {
                break;
            }
            let parent = node.parent;
            self.subtree_next[n as usize] = value;
            n = parent;
        }
    }

    /// Makes `n` due now (it is evaluated by the next walk that reaches it).
    pub(crate) fn make_due(&mut self, n: u32, odo: Odometer) {
        let node = self.node_mut(n);
        let at = odo.at(node.key.level);
        if node.next_check > at {
            node.next_check = at;
        }
        self.lower_subtree_next(n, odo);
    }

    /// True when some descendant of `n` is held by the sink.
    pub(crate) fn subtree_has_sink(&self, n: u32) -> bool {
        let Some(children) = self.children(n) else {
            return false;
        };
        children
            .iter()
            .any(|&c| self.node(c).sink.is_some() || self.subtree_has_sink(c))
    }

    /// True when some descendant of `n` is a family parent.
    pub(crate) fn subtree_has_family(&self, n: u32) -> bool {
        let Some(children) = self.children(n) else {
            return false;
        };
        children
            .iter()
            .any(|&c| self.node(c).family != NONE || self.subtree_has_family(c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::math::IVec3;

    #[test]
    fn children_are_consecutive_and_slots_are_reused() {
        let mut tree: Tree<u8> = Tree::default();
        let root = tree.alloc_root(LodKey::new(3, IVec3::new(-1, 0, 0)), 0, 0, 0);
        let first = tree.alloc_children(root, [0; 8], 0);
        for (i, child) in tree.node(root).key.children().iter().enumerate() {
            assert_eq!(tree.node(first + i as u32).key, *child);
            assert_eq!(tree.node(first + i as u32).parent, root);
            assert_eq!(tree.child(root, i), first + i as u32);
        }
        let grand = tree.alloc_children(first + 3, [0; 8], 0);
        assert_eq!(tree.live, 17);
        tree.node_mut(grand + 2).class = Some(NodeClass::Opaque);
        let mut freed = Vec::new();
        let mut classes = Vec::new();
        tree.free_children(root, &mut |key, _, class, _| {
            freed.push(key);
            classes.push((key, class));
        });
        // The callback sees each node's class (the lifetime sweep caches it with the mesh).
        let grand_key = tree.node(first + 3).key.children()[2];
        assert!(classes.contains(&(grand_key, Some(NodeClass::Opaque))));
        assert_eq!(freed.len(), 16);
        assert_eq!(tree.live, 1);
        assert_eq!(tree.node(root).children, NONE);
        // Both blocks come back.
        let again = tree.alloc_children(root, [0; 8], 1);
        assert!(again == first || again == grand);
        assert_eq!(tree.live, 9);
    }

    #[test]
    fn due_marks_propagate_to_the_ancestors() {
        let mut tree: Tree<u8> = Tree::default();
        let root = tree.alloc_root(LodKey::new(2, IVec3::ZERO), 0, 0, 0);
        let first = tree.alloc_children(root, [0; 8], 0);
        for n in [root, first, first + 1, first + 2] {
            tree.node_mut(n).next_check = 100.0;
            tree.subtree_next[n as usize] = 100.0;
        }
        let odo = Odometer {
            travel: 5.0,
            drift: 0.0,
        };
        tree.make_due(first + 1, odo);
        assert_eq!(tree.node(first + 1).next_check, 5.0);
        assert_eq!(tree.subtree_next[root as usize], 5.0);
        assert_eq!(tree.node(root).next_check, 100.0);
        assert_eq!(tree.subtree_next[first as usize], 100.0);
        // With drift, every level is due at its own odometer: travel + 2^L · drift.
        let odo = Odometer {
            travel: 3.0,
            drift: 0.25,
        };
        tree.make_due(first + 2, odo);
        assert_eq!(tree.node(first + 2).next_check, 3.0 + 2.0 * 0.25);
        assert_eq!(tree.subtree_next[root as usize], 3.0 + 4.0 * 0.25);
        assert_eq!(odo.at(0), 3.25);
    }
}
