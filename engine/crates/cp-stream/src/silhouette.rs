//! Skyline nodes (STREAMING.md §7.2). The cube-edge silhouette band is part of the metric
//! ([`crate::metric::in_band`]).
//!
//! Every 8th frame, for each Primary or Omni view whose eye is less than 5 km above the cube's
//! reference surface, 512 azimuth bins around the view's up direction collect the highest
//! elevation angle of the top corner of every drawn non-void leaf within 20 km (from its mesh
//! bounds). A leaf whose top elevation lies within two cell angles (`2 · 2^L / d`) of the
//! maximum of the bins its box spans in azimuth is a skyline node, and so are its ancestors (so
//! that a split skyline node does not merge back at once). A split node also stays a skyline
//! node while the top of one of its drawn leaves lies within twice its own tolerance of that
//! maximum ([`RELEASE_FACTOR`]). Both keep the flag stable across a split: judged by its own bin
//! alone, a big box's top corner could land in a bin of its own and win it while its children's
//! corners, in the bins next to it, did not, so it split and merged back every pass (an LOD pump
//! with the skyline period, deviation recorded in `lib.rs`). All directions count.
//!
//! Two more rules close the pumps that these left (E3 acceptance, repair round 1: the
//! deterministic settle never ended at the start of `flight` and `lowpass` and at 12 s and
//! 42 s of `edge`):
//!
//! - **Own top.** A split node whose own mesh is known (a split skyline node of the pass
//!   before, or the parent of a running ramp) is measured like a leaf, except that its top
//!   enters no bin, and keeps the flag while that top lies within [`RELEASE_FACTOR`] times its
//!   tolerance of the maximum. The top corner of a mesh box is a corner of a box, not a point
//!   of the mesh: above a cube edge, where `up` is diagonal, the corner of a level-5 chunk
//!   stands some hundred metres over anything its children draw. Such a chunk was a skyline
//!   node as a leaf, split, lost the flag (no child came within twice its tolerance), merged
//!   and won the flag back, with the period of two passes.
//! - **A leaf is judged as a leaf.** When a pass is applied, a node that is not split gets the
//!   flag only by the leaf rule (its own top within its own tolerance). The loose reasons
//!   (the release threshold, the own top beyond the tolerance, being an ancestor) belong to
//!   split nodes; they are found from children that were measured frames before, and a merge
//!   may have ended since. Such a merged leaf arrived with the flag its children had earned
//!   it, split at once (the gain), was judged as a leaf by the next pass, lost the flag in the
//!   middle of its fade and merged again: one family faded up and down for ever.
//!
//! In Realtime and Deterministic mode a pass is spread over its period: the frame that starts
//! it takes the eyes and the list of held chunks, each frame of the period measures a seventh
//! of the list against those eyes, and the frame that starts the next pass sets the flags. Done
//! in one frame, the pass took 0.7 ms of the frame thread at 3,400 held chunks (two `atan2`
//! and an `asin` per chunk) and was the 99th percentile of the selection time on every eighth
//! frame (gate A6). Settle and Inline mode run the whole pass in its first frame.

use core::f64::consts::PI;

/// √3: the half-diagonal of a cube over its half edge.
const SQRT_3: f64 = 1.732_050_807_568_877_2;

use cp_core::coords::LodKey;
use cp_core::det;
use cp_core::math::DVec3;

use crate::metric;
use crate::octree::NONE;
use crate::streamer::Core;
use rustc_hash::FxHashSet;

use crate::config::StreamMode;
use crate::walls::Role;

/// Azimuth bins.
const BINS: usize = 512;
/// Leaves farther than this from the eye are ignored, m.
const RADIUS_M: f64 = 20_000.0;
/// Skylines are refreshed every this many frames.
pub(crate) const SKYLINE_PERIOD: u64 = 8;

/// A split node keeps its skyline flag while the top of one of its drawn leaves lies within
/// this many times its own tolerance (`2 · 2^L / d`) of the bin's maximum: the release
/// threshold of the split. Its children's tops can lie up to one of its cells lower than its
/// own did, so without the margin a split skyline node merged back at the next pass and split
/// again at the one after (an LOD pump with the skyline period).
const RELEASE_FACTOR: f64 = 2.0;

/// Stamp of a node the applied pass did not reach.
const UNSEEN: u8 = 0;
/// Stamp of a node the applied pass reached without giving it the flag.
const SEEN: u8 = 1;
/// Stamp of a node the applied pass found a skyline node.
const FLAGGED: u8 = 2;

/// One candidate leaf of a skyline pass.
#[derive(Clone, Copy, Debug)]
struct Top {
    n: u32,
    /// The leaf's key when it was measured.
    key: LodKey,
    bin: usize,
    elevation: f64,
    /// Distance from the eye to the top corner, m.
    distance: f64,
    /// Bins on each side of `bin` that the leaf's box spans in azimuth.
    half_bins: usize,
    /// The top of a split skyline node's own mesh: it entered no bin and keeps the node's flag
    /// only by the leaf rule (see the module documentation).
    own: bool,
}

/// The skyline of one view of one grid while a pass collects it.
#[derive(Clone, Debug)]
struct SkyView {
    /// Grid slot.
    g: usize,
    eye: DVec3,
    /// Look-ahead and detail radius of an observer whose skyline may only refine nearby nodes.
    local_detail: Option<(DVec3, f64)>,
    /// Unit up.
    up: DVec3,
    /// A basis of the horizontal plane.
    u1: DVec3,
    u2: DVec3,
    /// Highest top elevation per azimuth bin.
    bins: Vec<f64>,
    tops: Vec<Top>,
    /// The range maxima of `bins`, once every chunk is measured.
    maxima: Option<BinMax>,
    /// Tops of `tops` judged so far.
    judged: usize,
    /// Ancestors found so far, by key.
    seen: FxHashSet<LodKey>,
    /// The skyline nodes found so far, each with whether the leaf rule found it (its own top
    /// within its own tolerance); the others are split nodes kept by the release threshold or
    /// by their own top.
    found: Vec<(u32, bool)>,
}

/// A skyline pass under way (see the module documentation).
#[derive(Clone, Debug, Default)]
pub(crate) struct SkyPass {
    /// A pass was started and is not applied yet.
    active: bool,
    /// The frame that started it.
    started: u64,
    /// The views of the pass.
    views: Vec<SkyView>,
    /// The held chunks when the pass started, then (from `own_from` on) the split skyline
    /// nodes of the pass before it.
    nodes: Vec<u32>,
    /// Index in `nodes` of the first split skyline node.
    own_from: usize,
    /// Nodes of `nodes` measured so far.
    cursor: usize,
    /// Scratch of the pass's end, per node slot: [`UNSEEN`], [`SEEN`] or [`FLAGGED`].
    stamps: Vec<u8>,
}

/// Range maxima over the circular bins: `table[k][i]` is the maximum of the `2^k` bins from `i`
/// on (wrapping). A window of `w` bins is the maximum of two overlapping power-of-two windows.
#[derive(Clone, Debug)]
struct BinMax {
    table: Vec<Vec<f64>>,
}

impl BinMax {
    fn new(bins: &[f64]) -> Self {
        let mut table = vec![bins.to_vec()];
        let mut span = 1;
        while span * 2 <= BINS {
            let last = &table[table.len() - 1];
            let next: Vec<f64> = (0..BINS)
                .map(|i| det::max(last[i], last[(i + span) % BINS]))
                .collect();
            table.push(next);
            span *= 2;
        }
        Self { table }
    }

    /// The maximum of the `width` bins (1..=BINS) from `first` on, wrapping.
    fn max(&self, first: usize, width: usize) -> f64 {
        let k = (usize::BITS - 1 - width.leading_zeros()) as usize;
        let span = 1_usize << k;
        det::max(
            self.table[k][first % BINS],
            self.table[k][(first + width - span) % BINS],
        )
    }
}

impl<M: Clone + Send + 'static> Core<M> {
    /// Advances the skyline pass: starts one every [`SKYLINE_PERIOD`] frames (after applying the
    /// one before it), measures a share of its chunks in each frame of the first half of the
    /// period and judges a share of the measured tops in each frame of the second half; nodes
    /// whose flag changes become due when the pass is applied.
    pub(crate) fn update_skylines(&mut self) {
        let spread = matches!(
            self.mode,
            StreamMode::Realtime | StreamMode::Deterministic { .. }
        );
        if self.frame.is_multiple_of(SKYLINE_PERIOD) {
            if self.sky.active {
                self.skyline_collect(usize::MAX);
                self.skyline_judge(usize::MAX);
                self.skyline_apply();
            }
            self.skyline_start();
            if !spread {
                self.skyline_collect(usize::MAX);
                self.skyline_judge(usize::MAX);
                self.skyline_apply();
                return;
            }
        }
        if self.sky.active {
            let half = (SKYLINE_PERIOD / 2) as usize;
            if self.frame.saturating_sub(self.sky.started) < half as u64 {
                let share = self.sky.nodes.len().div_ceil(half);
                self.skyline_collect(share);
            } else {
                self.skyline_collect(usize::MAX);
                let tops: usize = self.sky.views.iter().map(|view| view.tops.len()).sum();
                self.skyline_judge(tops.div_ceil(half));
            }
        }
    }

    /// Starts a pass: the eyes of the views and the held chunks of this frame.
    fn skyline_start(&mut self) {
        let enabled = self.pressure.skyline_on() && self.config.skyline_gain > 1.0;
        let mut pass = core::mem::take(&mut self.sky);
        pass.active = true;
        pass.started = self.frame;
        pass.views.clear();
        pass.nodes.clear();
        pass.cursor = 0;
        if enabled {
            for (g, grid) in self.grids.iter().enumerate() {
                if grid.desc.cube.is_none() {
                    continue;
                }
                for view in &grid.views {
                    if !view.is_omni() || view.altitude >= self.config.skyline_max_altitude_m {
                        continue;
                    }
                    let up = if view.up.length_squared() > 0.0 {
                        view.up.normalize()
                    } else {
                        DVec3::Y
                    };
                    let helper = if up.x.abs() < 0.9 { DVec3::X } else { DVec3::Z };
                    let u1 = up.cross(helper).normalize();
                    let u2 = up.cross(u1);
                    pass.views.push(SkyView {
                        g,
                        eye: view.eye,
                        local_detail: view.detail_radius.map(|radius| (view.ahead, radius)),
                        up,
                        u1,
                        u2,
                        bins: vec![f64::NEG_INFINITY; BINS],
                        tops: Vec::new(),
                        maxima: None,
                        judged: 0,
                        seen: FxHashSet::default(),
                        found: Vec::new(),
                    });
                }
            }
            if !pass.views.is_empty() {
                pass.nodes.extend_from_slice(&self.held);
            }
        }
        pass.own_from = pass.nodes.len();
        if !pass.views.is_empty() {
            for grid in &self.grids {
                pass.nodes.extend(
                    grid.skyline
                        .iter()
                        .copied()
                        .filter(|&n| self.tree.node(n).alive && self.tree.node(n).split),
                );
            }
        }
        self.sky = pass;
    }

    /// Measures up to `count` more chunks of the pass against its views. A chunk that left the
    /// sink since the pass started is skipped; a slot reused since then holds another held
    /// chunk, which counts like any.
    fn skyline_collect(&mut self, count: usize) {
        let mut pass = core::mem::take(&mut self.sky);
        let end = pass.nodes.len().min(pass.cursor.saturating_add(count));
        for (i, &n) in pass.nodes[pass.cursor..end].iter().enumerate() {
            let listed_own = pass.cursor + i >= pass.own_from;
            let node = self.tree.node(n);
            if !node.alive || !node.is_meshed() {
                continue;
            }
            let own = if listed_own {
                // A split skyline node (its children, or their descendants, are drawn).
                if !node.split || !node.skyline {
                    continue;
                }
                true
            } else {
                if node.sink.is_none() {
                    continue;
                }
                match self.role(n, NONE) {
                    Role::Leaf | Role::Child(_) => false,
                    // The parent of a running ramp: a leaf when the pass started, or about to
                    // be one. Its children are measured as leaves; it keeps or wins its flag
                    // by its own top (it may have started to split since the pass listed the
                    // split skyline nodes).
                    Role::Parent(_) => true,
                    Role::Out => continue,
                }
            };
            let Some([min, max]) = node.summary().and_then(|s| s.bounds) else {
                continue;
            };
            let g = usize::from(node.grid);
            let bounds = metric::bounds_of(node.key);
            let cell = metric::cell_m(node.key.level);
            let origin = bounds.min;
            let lo = DVec3::new(f64::from(min[0]), f64::from(min[1]), f64::from(min[2]));
            let hi = DVec3::new(f64::from(max[0]), f64::from(max[1]), f64::from(max[2])) + 1.0;
            for view in pass.views.iter_mut().filter(|view| view.g == g) {
                let eye_distance = metric::distance_to_box(view.eye, &bounds);
                if eye_distance > RADIUS_M {
                    continue;
                }
                let up = view.up;
                // The corner of the mesh box farthest along up.
                let corner = DVec3::new(
                    if up.x >= 0.0 { hi.x } else { lo.x },
                    if up.y >= 0.0 { hi.y } else { lo.y },
                    if up.z >= 0.0 { hi.z } else { lo.z },
                ) * cell
                    + origin;
                let v = corner - view.eye;
                let d = v.length();
                if d <= 0.0 {
                    continue;
                }
                let h = v.dot(up);
                let horizontal = v - up * h;
                let elevation = det::atan2(h, horizontal.length());
                let azimuth = det::atan2(horizontal.dot(view.u2), horizontal.dot(view.u1));
                let bin = (((azimuth + PI) / (2.0 * PI)) * BINS as f64).floor();
                let bin = det::clamp(bin, 0.0, (BINS - 1) as f64) as usize;
                if !own {
                    view.bins[bin] = det::max(view.bins[bin], elevation);
                }
                // Distant peaks still occlude the observer's local skyline. Only local
                // candidates may set the skyline flag that is shared with the Primary.
                if let Some((ahead, radius)) = view.local_detail {
                    let boundary = if node.split {
                        radius * self.config.merge_factor()
                    } else {
                        radius
                    };
                    if eye_distance > boundary && metric::distance_to_box(ahead, &bounds) > boundary
                    {
                        continue;
                    }
                }
                // Bins on each side that the box spans: its half-diagonal seen from the eye.
                let half_diagonal = 16.0 * cell * SQRT_3;
                let half_angle = if half_diagonal >= d {
                    PI
                } else {
                    det::asin(half_diagonal / d)
                };
                let half_bins = det::min(
                    (half_angle / (2.0 * PI) * BINS as f64).ceil(),
                    (BINS / 2 - 1) as f64,
                ) as usize;
                view.tops.push(Top {
                    n,
                    key: node.key,
                    bin,
                    elevation,
                    distance: d,
                    half_bins,
                    own,
                });
            }
        }
        pass.cursor = end;
        self.sky = pass;
    }

    /// Ends the pass: the skyline nodes of every grid are those its views found; nodes whose
    /// flag changes become due.
    fn skyline_apply(&mut self) {
        let mut pass = core::mem::take(&mut self.sky);
        pass.active = false;
        self.skyline_frame = pass.started;
        let mut fresh: Vec<Vec<(u32, bool)>> = vec![Vec::new(); self.grids.len()];
        for view in &mut pass.views {
            if let Some(out) = fresh.get_mut(view.g) {
                out.append(&mut view.found);
            }
        }
        pass.views.clear();
        pass.nodes.clear();
        self.sky = pass;
        // One stamp per node slot tells whether the pass has the node already: an ancestor
        // chain ends at the first stamped node, and the difference to the old flags needs no
        // sorted lists.
        let mut stamps = core::mem::take(&mut self.sky.stamps);
        stamps.clear();
        stamps.resize(self.tree.nodes.len(), UNSEEN);
        for (g, found) in fresh.into_iter().enumerate() {
            let mut now: Vec<u32> = Vec::with_capacity(found.len() * 2);
            for (n, by_leaf_rule) in found {
                // Found frames ago: the node may be gone, or its slot another grid's.
                let node = self.tree.node(n);
                if !node.alive || usize::from(node.grid) != g {
                    continue;
                }
                let stamp = stamps[n as usize];
                if stamp == FLAGGED {
                    continue;
                }
                // The node itself: a split node for any reason, a cut leaf by the leaf rule
                // alone (see the module documentation).
                let flag = node.split || (by_leaf_rule && node.in_cut);
                if flag {
                    now.push(n);
                }
                stamps[n as usize] = if flag { FLAGGED } else { SEEN };
                if stamp != UNSEEN {
                    // Its ancestors were stamped with it.
                    continue;
                }
                // Its ancestors: ancestors of skyline leaves are skyline nodes too, while they
                // are split.
                let mut x = self.tree.node(n).parent;
                while x != NONE && stamps[x as usize] == UNSEEN {
                    if self.tree.node(x).split {
                        stamps[x as usize] = FLAGGED;
                        now.push(x);
                    } else {
                        stamps[x as usize] = SEEN;
                    }
                    x = self.tree.node(x).parent;
                }
            }
            for n in self.skylines_back(g) {
                if stamps[n as usize] != FLAGGED {
                    stamps[n as usize] = FLAGGED;
                    now.push(n);
                }
            }
            let old = core::mem::take(&mut self.grids[g].skyline);
            for &n in &old {
                if self.tree.node(n).alive
                    && stamps[n as usize] != FLAGGED
                    && self.tree.node(n).skyline
                {
                    self.tree.node_mut(n).skyline = false;
                    self.make_due(n);
                }
            }
            for &n in &now {
                if !self.tree.node(n).skyline {
                    self.tree.node_mut(n).skyline = true;
                    self.make_due(n);
                }
            }
            self.grids[g].skyline = now;
        }
        self.sky.stamps = stamps;
    }

    /// Judges up to `count` more of the measured tops (every chunk must be measured): a leaf
    /// that still exists and lies on the skyline of its view is found, and so is the lowest
    /// ancestor that keeps its flag by the release threshold.
    fn skyline_judge(&mut self, count: usize) {
        let mut pass = core::mem::take(&mut self.sky);
        let mut left = count;
        for view in &mut pass.views {
            if left == 0 {
                break;
            }
            if view.maxima.is_none() {
                view.maxima = Some(BinMax::new(&view.bins));
            }
            let end = view.tops.len().min(view.judged.saturating_add(left));
            left -= end - view.judged;
            let first = view.judged;
            view.judged = end;
            let Some(maxima) = view.maxima.as_ref() else {
                continue;
            };
            let g = view.g;
            let root_level = self.grids[g].desc.roots.level;
            // The levels and the bins decide; a node is read only once it is found (most tops
            // lie far below their maximum, and every read of a node is a memory access).
            let same_node = |top: &Top| {
                let node = self.tree.node(top.n);
                node.alive && usize::from(node.grid) == g && node.key == top.key
            };
            for top in &view.tops[first..end] {
                // The highest top over the azimuths the leaf's box spans: a big box's top corner
                // can land in a bin of its own and be its trivial maximum while the bins next to
                // it hold higher tops (and its children, whose corners land there, are no
                // skyline nodes).
                let max = maxima.max(top.bin + BINS - top.half_bins, 2 * top.half_bins + 1);
                let level = top.key.level;
                if top.elevation >= max - 2.0 * metric::cell_m(level) / top.distance {
                    if same_node(top) {
                        view.found.push((top.n, true));
                    }
                    continue;
                }
                if top.own {
                    // A split node's own top keeps the node within the release threshold and
                    // nothing else (its ancestors are kept by the drawn leaves below them).
                    let release = RELEASE_FACTOR * 2.0 * metric::cell_m(level) / top.distance;
                    if top.elevation >= max - release && same_node(top) {
                        view.found.push((top.n, false));
                    }
                    continue;
                }
                // The lowest ancestor that keeps its flag by the release threshold (applying
                // the pass adds the ancestors above it). An ancestor lies one level higher per
                // step, so the levels decide without reading the nodes.
                // Not even the root: the cell size the release threshold needs is larger than
                // the root's (with a margin for the rounding of the two forms of the
                // comparison).
                let needed = (max - top.elevation) * top.distance / (RELEASE_FACTOR * 2.0);
                if needed > metric::cell_m(root_level) * 1.000_001 {
                    continue;
                }
                let Some(steps) = (1..=root_level.saturating_sub(level)).find(|&steps| {
                    let cell = metric::cell_m(level + steps);
                    top.elevation >= max - RELEASE_FACTOR * 2.0 * cell / top.distance
                }) else {
                    continue;
                };
                // Nearly every top keeps some high ancestor, and many tops the same one: the
                // ancestor's key tells whether it is found already, without the climb through
                // the nodes.
                let Some(ancestor) = top.key.ancestor_at(level + steps) else {
                    continue;
                };
                if !view.seen.insert(ancestor) || !same_node(top) {
                    continue;
                }
                let mut a = self.tree.node(top.n).parent;
                for _ in 1..steps {
                    if a == NONE {
                        break;
                    }
                    a = self.tree.node(a).parent;
                }
                if a != NONE {
                    view.found.push((a, false));
                }
            }
        }
        self.sky = pass;
    }
}
