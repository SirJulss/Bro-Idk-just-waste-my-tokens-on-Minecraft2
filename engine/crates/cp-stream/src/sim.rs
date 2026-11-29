//! Simulation residency (STREAMING.md §3.6, §7.11; `docs/PHYSIK.md:417-419`).
//!
//! [`SimResidency`] keeps the level-0 base chunks around the simulation's anchors in the base
//! cache of their world, so that the simulation's reads hit instead of generating. It is
//! independent of the [`crate::Streamer`]: a dedicated server runs it alone.
//!
//! - **Anchors.** An anchor is a box of level-0 chunk positions with a priority; physics
//!   supplies one per active body (its AABB swept over 2 s plus 32 m). Its keys are taken
//!   nearest to the box centre first, Empty ones (`quick_class`, `quick_subtree_empty`)
//!   skipped, at most `max_chunks_per_anchor` (2,048); [`AnchorStatus::truncated`] reports
//!   when more were wanted.
//! - **Prefetch.** At most two pump jobs of class Streaming with key 0 (they start before the
//!   render tokens' key 1 whenever a bulk slot frees) pin batches of eight keys with
//!   `VoxelSnapshot::try_pin`. Not Critical: Critical and Interactive jobs are never held back
//!   by the bulk limit (`cp-jobs/src/lib.rs:35-39`), so an uncapped Critical prefetch could
//!   occupy every worker.
//! - **Pins** are held while an anchor covers their key and released at the first
//!   [`SimResidency::update`] (or [`SimResidency::remove_anchor`]) that finds none.
//! - **Reads.** cp-stream never answers a simulation query (I4). A read that misses
//!   generates on the reading thread at once through cp-voxel's single-flight cache; the
//!   simulation passes `take_thread_read_stats()` to [`SimResidency::record_reads`] once per
//!   tick, and `generated + waited` is the "physics waited" count. Counting per thread keeps
//!   the prefetch on the workers out of it.
//!
//! Residency changes speed only, never a result: pins keep memoised base chunks, which are a
//! pure function of the key (`cp-voxel/src/cache.rs`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use cp_core::coords::LodKey;
use cp_core::ids::GridId;
use cp_core::math::{IAabb, IVec3};
use cp_jobs::{CancelToken, JobClass, JobSpawner, Priority};
use cp_voxel::{BasePin, NodeClass, ReadStats, VoxelSnapshot};
use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;

/// Most prefetch pump jobs alive at once (STREAMING.md §7.11).
const MAX_PUMPS: u32 = 2;
/// Keys one pump job pins before it hands over to its successor.
const BATCH: usize = 8;
/// The cp-jobs key of the prefetch pumps: before the render tokens (key 1).
const PUMP_KEY: u32 = 0;
/// Positions of an anchor box looked at, per allowed chunk: a larger box is clipped around
/// its centre first (and reported truncated).
const BOX_FACTOR: u64 = 8;

/// Identifies an anchor; chosen by the simulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnchorId(pub u64);

/// One anchor: a box of level-0 chunks of one grid that the simulation reads soon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnchorDesc {
    /// The anchor.
    pub id: AnchorId,
    /// The grid it reads.
    pub grid: GridId,
    /// Level-0 chunk positions (units of 32 m), half-open.
    pub chunks: IAabb,
    /// Fetch order between anchors: smaller values are fetched first (like the keys of
    /// `cp_jobs::Priority`).
    pub priority: u32,
}

/// What [`SimResidency::status`] reports for one anchor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AnchorStatus {
    /// Keys the anchor wants: its box without quick-Empty chunks, at most
    /// `max_chunks_per_anchor`.
    pub wanted: u32,
    /// Of those, keys pinned now.
    pub pinned: u32,
    /// Of those, keys not pinned yet (`wanted − pinned`).
    pub pending: u32,
    /// Chunks of the box left out because their quick class is Empty or their quick subtree
    /// is empty.
    pub skipped_empty: u32,
    /// True when the box held more non-Empty chunks than the anchor may pin (or more positions
    /// than were looked at).
    pub truncated: bool,
}

/// Counters of [`SimResidency`]: the simulation thread's base-cache reads per tick
/// ([`SimResidency::record_reads`]) and the prefetch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SimStats {
    /// Ticks recorded.
    pub ticks: u64,
    /// Reads that generated a chunk on the simulation thread in the last tick.
    pub generated_last: u64,
    /// The most in one tick.
    pub generated_max: u64,
    /// All ticks together.
    pub generated_total: u64,
    /// Reads that waited for another thread's generation in the last tick.
    pub waited_last: u64,
    /// The most in one tick.
    pub waited_max: u64,
    /// All ticks together.
    pub waited_total: u64,
    /// Time the simulation thread spent generating or waiting in the last tick, ms.
    pub blocked_ms_last: f64,
    /// The most in one tick, ms.
    pub blocked_ms_max: f64,
    /// All ticks together, ms.
    pub blocked_ms_total: f64,
    /// Keys pinned now, over all anchors and grids.
    pub pinned: u32,
    /// Keys waiting for a pump or being pinned.
    pub fetching: u32,
    /// Pins made by the pumps so far.
    pub prefetched: u64,
}

/// A key for a pump.
struct Fetch {
    grid: GridId,
    key: LodKey,
    snapshot: Arc<VoxelSnapshot>,
}

/// A pump's answer: the pin, or `None` when the producer stopped it.
struct Fetched {
    grid: GridId,
    key: LodKey,
    pin: Option<BasePin>,
}

/// What the residency shares with its pumps.
struct Shared {
    queue: Mutex<VecDeque<Fetch>>,
    results: Sender<Fetched>,
    live: AtomicU32,
    stop: AtomicBool,
    jobs: JobSpawner,
}

/// One anchor and the keys it wants.
struct Anchor {
    desc: AnchorDesc,
    /// The box's positions nearest first (clipped), as level-0 keys.
    order: Vec<LodKey>,
    /// True when the box was clipped.
    clipped: bool,
    /// The snapshot the wanted keys were filtered with.
    filtered_with: Option<Arc<VoxelSnapshot>>,
    /// Wanted keys, nearest first.
    keys: Vec<LodKey>,
    skipped: u32,
    truncated: bool,
}

/// The simulation residency; see the [module documentation](self).
pub struct SimResidency {
    max_per_anchor: u32,
    anchors: BTreeMap<AnchorId, Anchor>,
    pins: BTreeMap<(GridId, LodKey), BasePin>,
    /// Keys queued or being pinned by a pump.
    requested: BTreeSet<(GridId, LodKey)>,
    shared: Arc<Shared>,
    receiver: Receiver<Fetched>,
    stats: SimStats,
}

impl core::fmt::Debug for SimResidency {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SimResidency")
            .field("anchors", &self.anchors.len())
            .field("pins", &self.pins.len())
            .field("requested", &self.requested.len())
            .finish_non_exhaustive()
    }
}

/// The positions of `chunks` nearest to its centre first (ties in key order), clipped around
/// the centre to at most `limit` positions; true when clipped.
///
/// The clip shaves the longest axis (ties: x, y, z) one position at a time, at the max end
/// while its size is even and at the min end while it is odd, until at most `limit` positions
/// remain. It is computed in closed form in i64, so any box works (an i32 box can be 2^32 wide,
/// and shaving one position per step would never end): every axis is shaved at size `h` (in
/// axis order) before any is shaved at `h − 1`, so the result is the box capped at the largest
/// size whose volume fits, plus the leading axes of the next size shaved one more.
fn ordered_positions(chunks: IAabb, limit: u64) -> (Vec<LodKey>, bool) {
    if chunks.is_empty() {
        return (Vec::new(), false);
    }
    let min0 = chunks.min.as_i64vec3();
    let max0 = chunks.max.as_i64vec3();
    let size = (max0 - min0).to_array();
    let limit = u128::from(limit.max(1));
    let volume = |s: [i64; 3]| s.iter().map(|&v| v.max(0) as u128).product::<u128>();
    let capped = |h: i64| size.map(|s| s.min(h));
    let clipped = volume(size) > limit;
    let mut kept = size;
    if clipped {
        // The largest cap `lo` whose volume fits (1 always does) and the next one, `hi`.
        let (mut lo, mut hi) = (1_i64, size.iter().copied().max().unwrap_or(1));
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if volume(capped(mid)) <= limit {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        kept = capped(hi);
        for axis in 0..3 {
            if volume(kept) <= limit {
                break;
            }
            if kept[axis] == hi {
                kept[axis] = lo;
            }
        }
    }
    // Shaving from size t to t − 1 takes the max end for an even t and the min end for an odd
    // one: count the even and odd sizes in (kept, size].
    let mut min = min0;
    let mut max = max0;
    for axis in 0..3 {
        let evens = size[axis] / 2 - kept[axis] / 2;
        let odds = size[axis] - kept[axis] - evens;
        max[axis] -= evens;
        min[axis] += odds;
    }
    // Doubled coordinates: the centre of position p is 2p + 1, the box centre min + max.
    let centre = min0 + max0;
    let count = usize::try_from(volume(kept)).unwrap_or(0);
    let mut keys: Vec<(i128, LodKey)> = Vec::with_capacity(count);
    for x in min.x..max.x {
        for y in min.y..max.y {
            for z in min.z..max.z {
                let d = cp_core::math::I64Vec3::new(2 * x + 1, 2 * y + 1, 2 * z + 1) - centre;
                let (dx, dy, dz) = (i128::from(d.x), i128::from(d.y), i128::from(d.z));
                let d2 = dx * dx + dy * dy + dz * dz;
                // Inside the i32 box: min only grew and max only shrank.
                let p = IVec3::new(x as i32, y as i32, z as i32);
                keys.push((d2, LodKey::lod0(p)));
            }
        }
    }
    keys.sort_unstable();
    (keys.into_iter().map(|(_, key)| key).collect(), clipped)
}

impl Anchor {
    fn new(desc: AnchorDesc, max_per_anchor: u32) -> Self {
        let limit = BOX_FACTOR
            .saturating_mul(u64::from(max_per_anchor))
            .max(4096);
        let (order, clipped) = ordered_positions(desc.chunks, limit);
        Self {
            desc,
            order,
            clipped,
            filtered_with: None,
            keys: Vec::new(),
            skipped: 0,
            truncated: false,
        }
    }

    /// Filters the box with `snapshot`: Empty chunks out, at most `max` keys.
    fn filter(&mut self, snapshot: &Arc<VoxelSnapshot>, max: u32) {
        if self
            .filtered_with
            .as_ref()
            .is_some_and(|seen| Arc::ptr_eq(seen, snapshot))
        {
            return;
        }
        self.keys.clear();
        self.skipped = 0;
        self.truncated = self.clipped;
        for &key in &self.order {
            if snapshot.quick_class(key) == Some(NodeClass::Empty)
                || snapshot.quick_subtree_empty(key)
            {
                self.skipped += 1;
                continue;
            }
            if self.keys.len() >= max as usize {
                self.truncated = true;
                continue;
            }
            self.keys.push(key);
        }
        self.filtered_with = Some(Arc::clone(snapshot));
    }
}

impl SimResidency {
    /// A residency without anchors whose pumps run on `jobs`; each anchor pins at most
    /// `max_chunks_per_anchor` chunks (2,048 by STREAMING.md §2.3).
    #[must_use]
    pub fn new(jobs: JobSpawner, max_chunks_per_anchor: u32) -> Self {
        let (results, receiver) = crossbeam_channel::unbounded();
        Self {
            max_per_anchor: max_chunks_per_anchor,
            anchors: BTreeMap::new(),
            pins: BTreeMap::new(),
            requested: BTreeSet::new(),
            shared: Arc::new(Shared {
                queue: Mutex::new(VecDeque::new()),
                results,
                live: AtomicU32::new(0),
                stop: AtomicBool::new(false),
                jobs,
            }),
            receiver,
            stats: SimStats::default(),
        }
    }

    /// Adds an anchor or replaces the one with the same id; takes effect at the next
    /// [`SimResidency::update`].
    pub fn set_anchor(&mut self, anchor: AnchorDesc) {
        if let Some(existing) = self.anchors.get_mut(&anchor.id) {
            if existing.desc == anchor {
                return;
            }
            if existing.desc.chunks == anchor.chunks && existing.desc.grid == anchor.grid {
                existing.desc = anchor;
                return;
            }
        }
        self.anchors
            .insert(anchor.id, Anchor::new(anchor, self.max_per_anchor));
    }

    /// Removes an anchor and releases at once the pins no other anchor wants.
    pub fn remove_anchor(&mut self, id: AnchorId) {
        if self.anchors.remove(&id).is_some() {
            let wanted = self.wanted();
            self.release_unwanted(&wanted);
        }
    }

    /// At a tick boundary, with the latest snapshot of every grid: takes the pins the pumps
    /// made, recomputes what the anchors want, releases what no anchor wants, queues what is
    /// missing and starts pumps. Anchors of a grid missing from `grids` keep what they had.
    pub fn update(&mut self, grids: &[(GridId, &Arc<VoxelSnapshot>)]) {
        self.receive();
        let max = self.max_per_anchor;
        for anchor in self.anchors.values_mut() {
            if let Some((_, snapshot)) = grids.iter().find(|(g, _)| *g == anchor.desc.grid) {
                anchor.filter(snapshot, max);
            }
        }
        let wanted = self.wanted();
        self.release_unwanted(&wanted);
        self.refill(&wanted, grids);
        self.ensure_pumps();
    }

    /// Adds the simulation thread's base-cache reads of one tick
    /// (`cp_voxel::take_thread_read_stats()`, taken once per tick on that thread).
    pub fn record_reads(&mut self, reads: ReadStats) {
        let s = &mut self.stats;
        let blocked_ms = reads.blocked_ns as f64 / 1e6;
        s.ticks += 1;
        s.generated_last = reads.generated;
        s.generated_max = s.generated_max.max(reads.generated);
        s.generated_total += reads.generated;
        s.waited_last = reads.waited;
        s.waited_max = s.waited_max.max(reads.waited);
        s.waited_total += reads.waited;
        s.blocked_ms_last = blocked_ms;
        s.blocked_ms_max = cp_core::det::max(s.blocked_ms_max, blocked_ms);
        s.blocked_ms_total += blocked_ms;
    }

    /// The status of anchor `id` as of the last [`SimResidency::update`].
    #[must_use]
    pub fn status(&self, id: AnchorId) -> Option<AnchorStatus> {
        let anchor = self.anchors.get(&id)?;
        let grid = anchor.desc.grid;
        let pinned = anchor
            .keys
            .iter()
            .filter(|&&key| self.pins.contains_key(&(grid, key)))
            .count() as u32;
        let wanted = anchor.keys.len() as u32;
        Some(AnchorStatus {
            wanted,
            pinned,
            pending: wanted - pinned,
            skipped_empty: anchor.skipped,
            truncated: anchor.truncated,
        })
    }

    /// The counters.
    #[must_use]
    pub fn stats(&self) -> SimStats {
        SimStats {
            pinned: self.pins.len() as u32,
            fetching: self.requested.len() as u32,
            ..self.stats
        }
    }

    /// The pins the pumps made since the last call.
    fn receive(&mut self) {
        while let Ok(fetched) = self.receiver.try_recv() {
            let id = (fetched.grid, fetched.key);
            self.requested.remove(&id);
            if let Some(pin) = fetched.pin {
                self.stats.prefetched += 1;
                self.pins.insert(id, pin);
            }
        }
    }

    /// Every wanted key with its fetch order `(anchor priority, rank in the anchor, anchor)`,
    /// the best over the anchors that want it.
    fn wanted(&self) -> BTreeMap<(GridId, LodKey), (u32, u32, AnchorId)> {
        let mut wanted: BTreeMap<(GridId, LodKey), (u32, u32, AnchorId)> = BTreeMap::new();
        for (&id, anchor) in &self.anchors {
            for (rank, &key) in anchor.keys.iter().enumerate() {
                let order = (anchor.desc.priority, rank as u32, id);
                wanted
                    .entry((anchor.desc.grid, key))
                    .and_modify(|best| *best = (*best).min(order))
                    .or_insert(order);
            }
        }
        wanted
    }

    /// Drops the pins and queued fetches nobody wants any more. Keys a pump took stay
    /// requested until their answer arrives (and their pin is dropped then).
    fn release_unwanted(&mut self, wanted: &BTreeMap<(GridId, LodKey), (u32, u32, AnchorId)>) {
        self.pins.retain(|id, _| wanted.contains_key(id));
        let mut dropped = Vec::new();
        self.shared.queue.lock().retain(|fetch| {
            let keep = wanted.contains_key(&(fetch.grid, fetch.key));
            if !keep {
                dropped.push((fetch.grid, fetch.key));
            }
            keep
        });
        for id in dropped {
            self.requested.remove(&id);
        }
    }

    /// Rebuilds the fetch queue: every wanted key that is neither pinned nor in flight, in
    /// fetch order.
    fn refill(
        &mut self,
        wanted: &BTreeMap<(GridId, LodKey), (u32, u32, AnchorId)>,
        grids: &[(GridId, &Arc<VoxelSnapshot>)],
    ) {
        let mut queue = self.shared.queue.lock();
        // What is still queued was not taken: forget it and queue anew.
        for fetch in queue.drain(..) {
            self.requested.remove(&(fetch.grid, fetch.key));
        }
        let mut missing: Vec<((u32, u32, AnchorId), GridId, LodKey)> = wanted
            .iter()
            .filter(|(id, _)| !self.pins.contains_key(id) && !self.requested.contains(id))
            .map(|(&(grid, key), &order)| (order, grid, key))
            .collect();
        missing.sort_unstable();
        for (_, grid, key) in missing {
            let Some((_, snapshot)) = grids.iter().find(|(g, _)| *g == grid) else {
                continue;
            };
            queue.push_back(Fetch {
                grid,
                key,
                snapshot: Arc::clone(snapshot),
            });
            self.requested.insert((grid, key));
        }
    }

    fn ensure_pumps(&self) {
        while !self.shared.queue.lock().is_empty() && acquire(&self.shared) {
            spawn(Arc::clone(&self.shared));
        }
    }
}

impl Drop for SimResidency {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.queue.lock().clear();
    }
}

/// Takes a pump slot if fewer than [`MAX_PUMPS`] are alive.
fn acquire(shared: &Shared) -> bool {
    let mut live = shared.live.load(Ordering::Acquire);
    loop {
        if live >= MAX_PUMPS {
            return false;
        }
        match shared
            .live
            .compare_exchange_weak(live, live + 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return true,
            Err(now) => live = now,
        }
    }
}

/// A pump slot; dropping it releases the slot (also when cp-jobs drops the closure unrun).
struct Slot(Arc<Shared>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::AcqRel);
    }
}

fn spawn(shared: Arc<Shared>) {
    let jobs = shared.jobs.clone();
    let slot = Slot(shared);
    jobs.spawn_detached(
        Priority::new(JobClass::Streaming, PUMP_KEY),
        move |cancel| pump(cancel, slot),
    );
}

/// One pump job: pins up to [`BATCH`] keys, then hands its slot to a successor while work is
/// left.
fn pump(cancel: &CancelToken, slot: Slot) {
    let shared = Arc::clone(&slot.0);
    let stop = || shared.stop.load(Ordering::Acquire) || cancel.is_cancelled();
    let batch: Vec<Fetch> = {
        let mut queue = shared.queue.lock();
        let n = queue.len().min(BATCH);
        queue.drain(..n).collect()
    };
    for fetch in batch {
        let pin = if stop() {
            None
        } else {
            fetch.snapshot.try_pin(fetch.key, &stop).ok()
        };
        // A residency that is gone needs no answer.
        let _ = shared.results.send(Fetched {
            grid: fetch.grid,
            key: fetch.key,
            pin,
        });
    }
    if stop() {
        return;
    }
    if !shared.queue.lock().is_empty() {
        let jobs = shared.jobs.clone();
        jobs.spawn_detached(
            Priority::new(JobClass::Streaming, PUMP_KEY),
            move |cancel| pump(cancel, slot),
        );
        return;
    }
    drop(slot);
    // Work queued after the empty check, while this pump still counted, would wait for the
    // next update otherwise.
    if !shared.queue.lock().is_empty() && acquire(&shared) {
        spawn(shared);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_come_nearest_first() {
        let chunks = IAabb::new(IVec3::new(-2, 0, 10), IVec3::new(2, 3, 13));
        let (keys, clipped) = ordered_positions(chunks, 1000);
        assert!(!clipped);
        assert_eq!(keys.len(), 4 * 3 * 3);
        // The centre position (doubled centre (0, 3, 23)): x ∈ {-1, 0}, y = 1, z = 11.
        let d2 = |key: &LodKey| {
            let d = key.pos * 2 + IVec3::ONE - (chunks.min + chunks.max);
            d.x * d.x + d.y * d.y + d.z * d.z
        };
        assert!(keys.windows(2).all(|w| d2(&w[0]) <= d2(&w[1])));
        assert_eq!(keys[0], LodKey::lod0(IVec3::new(-1, 1, 11)));
        assert!(keys.iter().all(|k| chunks.contains(k.pos) && k.level == 0));
    }

    /// The clip one position at a time (the rule `ordered_positions` computes in closed form).
    fn shaved(chunks: IAabb, limit: u64) -> (IVec3, IVec3, bool) {
        let (mut min, mut max) = (chunks.min, chunks.max);
        let volume = |min: IVec3, max: IVec3| {
            let s = max - min;
            s.x as u64 * s.y as u64 * s.z as u64
        };
        let mut clipped = false;
        while volume(min, max) > limit {
            let s = max - min;
            let axis = if s.x >= s.y && s.x >= s.z {
                0
            } else if s.y >= s.z {
                1
            } else {
                2
            };
            if s[axis] <= 1 {
                break;
            }
            if s[axis] % 2 == 0 {
                max[axis] -= 1;
            } else {
                min[axis] += 1;
            }
            clipped = true;
        }
        (min, max, clipped)
    }

    #[test]
    fn the_closed_form_clip_equals_shaving_one_position_at_a_time() {
        let mut rng = cp_core::hash::Rng::new(5, 1);
        for _ in 0..2000 {
            let min = IVec3::new(
                rng.range_u32(0, 40) as i32 - 20,
                rng.range_u32(0, 40) as i32 - 20,
                rng.range_u32(0, 40) as i32 - 20,
            );
            let size = IVec3::new(
                rng.range_u32(1, 30) as i32,
                rng.range_u32(1, 30) as i32,
                rng.range_u32(1, 30) as i32,
            );
            let chunks = IAabb::new(min, min + size);
            let limit = u64::from(rng.range_u32(1, 3000));
            let (lo, hi, clipped) = shaved(chunks, limit);
            let (keys, got) = ordered_positions(chunks, limit);
            assert_eq!(got, clipped, "{chunks:?} {limit}");
            let volume = (hi - lo).x as usize * (hi - lo).y as usize * (hi - lo).z as usize;
            assert_eq!(keys.len(), volume, "{chunks:?} {limit}");
            assert!(
                keys.iter()
                    .all(|k| k.pos.cmpge(lo).all() && k.pos.cmplt(hi).all()),
                "{chunks:?} {limit}: not the shaved box {lo:?}..{hi:?}"
            );
        }
    }

    #[test]
    fn extreme_anchor_boxes_are_clipped_without_overflow() {
        // `max - min` of these boxes overflows i32, and shaving one position per step would take
        // billions of steps.
        let start = std::time::Instant::now();
        for chunks in [
            IAabb::new(
                IVec3::splat(i32::MIN / 2 - 10),
                IVec3::splat(i32::MAX / 2 + 10),
            ),
            IAabb::new(IVec3::splat(i32::MIN), IVec3::splat(i32::MAX)),
            IAabb::new(IVec3::new(i32::MIN, 0, 0), IVec3::new(i32::MAX, 1, 1)),
        ] {
            let (keys, clipped) = ordered_positions(chunks, 16_384);
            assert!(clipped);
            assert!(!keys.is_empty() && keys.len() <= 16_384, "{}", keys.len());
            assert!(keys.iter().all(|k| chunks.contains(k.pos)));
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn large_boxes_are_clipped_around_the_centre() {
        let chunks = IAabb::new(IVec3::new(-100, -2, -3), IVec3::new(100, 2, 3));
        let (keys, clipped) = ordered_positions(chunks, 480);
        assert!(clipped);
        assert!(keys.len() <= 480, "{}", keys.len());
        // The kept positions are the middle of the long axis.
        assert!(
            keys.iter().all(|k| k.pos.x.abs() <= 12),
            "{:?}",
            keys.last()
        );
        assert_eq!(ordered_positions(IAabb::EMPTY, 10).0.len(), 0);
    }
}
