//! The production side of the streamer (STREAMING.md §3.8 implementation, §5.2, §5.6, §7.7,
//! §7.9, §7.10): [`Producer`] implements the internal seam [`Produce`] that the frame thread
//! ([`crate::Streamer`]) drives.
//!
//! | module | contents |
//! |---|---|
//! | `queue` | [`queue::Job`] (one request, `Pending → Taken` by CAS), the published queue, `(band, key, sequence)` order |
//! | `pump` | the pump tokens: at most `bulk_limit + 2` Streaming jobs (key 1) that drain the queue in slices of 2 ms |
//! | `job` | family and single jobs, per-thread scratch, panic containment, edit-group parts |
//! | `mem_cache` | the memory mesh cache, `(ChunkKey, revision)`, LRU by bytes |
//! | `class_cache` | the class cache, LRU of at most 2^20 entries |
//! | `disk_cache` | the disk mesh cache in a cp-save pack store, the 64-byte key of §5.6 |
//! | `housekeeping` | the housekeeping thread: disk writes (bounded) and deferred drops |
//!
//! # Per frame
//! The frame thread calls [`Produce::invalidate`] for dirty keys, [`Produce::request_group`]
//! for an edit group, [`Produce::poll`] for results, [`Produce::cached`] / [`Produce::keep`]
//! while it applies them, and [`Produce::set_wanted`] with the whole wanted set. `set_wanted`
//! matches the set against the tracked requests by identity `(grid, kind)` and revisions:
//! known requests take the new band and key, new ones become jobs (or are answered at once by
//! the class cache), and the ones left out are cancelled — a pending job never runs, a running
//! one gets its flag, and a running or finished one that is wanted again with the same
//! revisions is revived instead of rebuilt. Then the `K` most urgent pending jobs,
//! `K = max(32, ⌈1.5 · T · 16.7 ms / unit_ms⌉)` with `unit_ms` the moving average of the job
//! time (64 in Deterministic mode), are swapped into the shared queue and tokens are spawned
//! up to `T`. Nothing is published while more than 256 results wait to be polled.
//!
//! # Modes (STREAMING.md §7.12)
//! - **Realtime**: `poll` never blocks and hands out results in the order they finished.
//! - **Settle**: like Realtime, with Interactive tokens on every worker.
//! - **Deterministic** `{ latency_frames: n }`: nothing is cancelled; the poll of frame `f`
//!   blocks until every request first published at a frame `<= f − n` and every edit group
//!   requested then has finished (it runs pending ones itself meanwhile) and returns exactly
//!   those results, in `(publish frame, GridId, LodKey)` order. `f` is the epoch of the latest
//!   `set_wanted` plus the polls since (one poll per update in this mode), or the frame of a
//!   later edit group.
//! - **Inline**: no tokens; `poll` runs every pending request on the calling thread and
//!   returns the results in the same order; edit groups run inside `request_group`.
//!
//! Results never depend on the mode or on cache state: a disk hit, a class-cache answer and a
//! job give the same outcome for the same key and revision.

mod class_cache;
mod disk_cache;
mod housekeeping;
mod job;
mod mem_cache;
mod pump;
mod queue;

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cp_core::coords::{ChunkKey, LodKey};
use cp_core::det;
use cp_core::ids::GridId;
use cp_jobs::{JobClass, JobError, JobHandle, JobSpawner, Priority};
use cp_voxel::NodeClass;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use rustc_hash::FxHashMap;

use crate::config::{StreamConfig, StreamMode, StreamTables};
use crate::seam::{
    BuildKind, BuildMs, BuildOutcome, BuildRequest, BuildResult, BuildSource, CachedMesh, Produce,
    ProduceStats,
};
use crate::sink::MeshBackend;
use crate::streamer::StreamError;

use class_cache::{ClassCache, ClassEntry};
use disk_cache::DiskCache;
use housekeeping::Housekeeping;
use job::{Finished, GroupPart, JobContext, Origin};
use mem_cache::MemCache;
use pump::Pumps;
use queue::{DeliveryKey, Job, JobState, Load, Order, SharedQueue, select_urgent};

/// Results that may wait to be polled before nothing new is published (STREAMING.md §7.7).
const MAX_UNDRAINED: usize = 256;
/// The band of merges and prefetch (STREAMING.md §7.7).
const PREFETCH_BAND: u8 = 3;
/// Keys per edit-group job (STREAMING.md §7.7).
const GROUP_KEYS_PER_JOB: usize = 8;
/// Smallest `K`.
const K_MIN: f64 = 32.0;
/// Largest `K`: an implementation bound, so that a tiny `unit_ms` cannot make the frame
/// thread sort thousands of requests.
const K_MAX: f64 = 4096.0;
/// `K` in Deterministic mode.
const K_DETERMINISTIC: usize = 64;
/// One frame at 60 Hz, ms.
const FRAME_MS: f64 = 16.7;
/// Initial `unit_ms` and the weight of a new sample in its moving average.
const UNIT_MS_START: f64 = 1.0;
const UNIT_MS_WEIGHT: f64 = 0.05;
/// Job times kept for the percentiles, and new samples between two recomputations.
const JOB_SAMPLES: usize = 512;
const JOB_SAMPLES_REFRESH: usize = 64;
/// Meshes collected for one deferred drop before they are sent at once.
const DROP_BATCH: usize = 64;
/// Longest wait for one result in a blocking Deterministic poll before it looks again.
const DETERMINISTIC_WAIT: Duration = Duration::from_millis(2);

/// What the pumps, the jobs and the frame thread share.
pub(crate) struct Shared<B: MeshBackend> {
    /// The published requests.
    pub queue: SharedQueue,
    /// Token bookkeeping.
    pub pumps: Pumps,
    /// Pending and running counts.
    pub load: Load,
    /// What the jobs need.
    pub ctx: JobContext<B>,
    /// Finished results.
    pub results: Sender<Finished<B::Mesh>>,
    /// The job system.
    pub jobs: JobSpawner,
    /// Set by the shutdown: tokens retire, generators stop.
    stopping: AtomicBool,
    /// Unit tests: a pause between sending a job's result and marking it finished, ms.
    #[cfg(test)]
    finish_delay_ms: std::sync::atomic::AtomicU64,
}

impl<B: MeshBackend> Shared<B> {
    /// True once the producer shuts down.
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// The shutdown flag, for cancel callbacks.
    pub fn stopping(&self) -> &AtomicBool {
        &self.stopping
    }

    /// Unit tests: waits `finish_delay_ms` (a worker preempted between the two steps).
    #[cfg(test)]
    pub fn test_delay_before_finished(&self) {
        let ms = self.finish_delay_ms.load(Ordering::Acquire);
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
}

/// Identity of a request (seam: `(grid, kind)`).
type Identity = (GridId, BuildKind);
/// Identity and revisions: one job exactly.
type JobKey = (GridId, BuildKind, [u64; 8]);

/// A wanted request.
struct Tracked {
    job: Arc<Job>,
    band: u8,
    key: u32,
    /// The `set_wanted` call that wanted it last.
    seen: u64,
}

/// One edit-group job on its way.
struct PartFlight<M> {
    /// `(key, revision)` of its members, for failures.
    members: Vec<(LodKey, u64)>,
    handle: Option<JobHandle<GroupPart<M>>>,
    done: Option<GroupPart<M>>,
}

/// One edit group on its way.
struct GroupFlight<M> {
    id: u64,
    grid: GridId,
    publish_frame: u64,
    /// The smallest member key (delivery order).
    key: LodKey,
    parts: Vec<PartFlight<M>>,
}

/// Cumulative counters of the frame thread.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    completed: u64,
    non_empty: u64,
    void_job: u64,
    dormant: u64,
    cancelled: u64,
    failed: u64,
    mem_hits: u64,
    /// Frames in which a delivered prefetch family was still wanted and not rebuilt.
    prefetch_kept: u64,
    /// Delivered requests that the next frame wanted again and were rebuilt.
    rebuilt_while_wanted: u64,
}

/// The production side; see the [module documentation](self).
pub(crate) struct Producer<B: MeshBackend> {
    shared: Arc<Shared<B>>,
    receiver: Receiver<Finished<B::Mesh>>,
    housekeeping: Housekeeping,
    mode: StreamMode,
    tracked: FxHashMap<Identity, Tracked>,
    /// Requests no longer wanted whose job still runs or whose result is on its way (and, in
    /// Deterministic mode, every unwanted job, which still runs and delivers).
    retired: FxHashMap<JobKey, Arc<Job>>,
    groups: Vec<GroupFlight<B::Mesh>>,
    /// Results received or answered and not yet handed out.
    stash: VecDeque<Finished<B::Mesh>>,
    /// Edit-group results in the stash.
    stash_groups: u32,
    mem: MemCache<B::Mesh>,
    classes: ClassCache,
    generation: u64,
    next_seq: u64,
    epoch: u64,
    polls_since: u64,
    frame_hint: u64,
    unit_ms: f64,
    samples: Vec<f32>,
    sample_next: usize,
    fresh_samples: usize,
    job_ms_p50: f32,
    job_ms_p99: f32,
    counts: Counts,
    /// Jobs whose last reference may free a snapshot: dropped on the housekeeping thread.
    trash: Vec<Arc<Job>>,
    /// Meshes evicted or replaced: dropped on the housekeeping thread.
    dropped: Vec<CachedMesh<B::Mesh>>,
    publish_buf: Vec<Arc<Job>>,
    candidates: Vec<(Order, Arc<Job>)>,
    shut_down: bool,
    /// Removed grids: jobs of the grid with a sequence below the value were made for the
    /// removed one, and their results are dropped ([`Produce::forget_grid`]).
    forgotten: FxHashMap<GridId, u64>,
}

impl<B: MeshBackend> core::fmt::Debug for Producer<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (longest_lead, timed_slices) = self.shared.pumps.slice_stats();
        f.debug_struct("Producer")
            .field("mode", &self.mode)
            .field("tracked", &self.tracked.len())
            .field("retired", &self.retired.len())
            .field("published", &self.shared.queue.len())
            .field("stash", &self.stash.len())
            .field("tokens", &self.shared.pumps.live())
            .field("tokens_peak", &self.shared.pumps.peak())
            .field("longest_slice_lead", &longest_lead)
            .field("timed_slices", &timed_slices)
            .field("mem_cache_entries", &self.mem.len())
            .field("mem_cache_bytes", &self.mem.bytes())
            .field("class_cache_entries", &self.classes.len())
            .field("class_cache_answers", &self.classes.hits())
            .field("disk_writes_queued", &self.housekeeping.queued_writes())
            .field("prefetch_kept", &self.counts.prefetch_kept)
            .field("rebuilt_while_wanted", &self.counts.rebuilt_while_wanted)
            .finish_non_exhaustive()
    }
}

/// True for a job whose result is still to come or still to be handed out.
fn is_live(state: JobState) -> bool {
    matches!(
        state,
        JobState::Pending | JobState::Taken | JobState::Finished
    )
}

impl<B: MeshBackend> Producer<B> {
    /// The production side for `config` on `jobs`; `backend` prepares meshes on the workers.
    ///
    /// # Errors
    /// [`StreamError::Disk`] when the disk cache cannot be opened, [`StreamError::InvalidConfig`]
    /// for content tables of different lengths or without air.
    pub(crate) fn new(
        config: &StreamConfig,
        jobs: JobSpawner,
        backend: Arc<B>,
        tables: StreamTables,
    ) -> Result<Self, StreamError> {
        let states = tables.flags.len();
        if states == 0
            || tables.render.len() != states
            || tables.cull_group.len() != states
            || tables.state_keys.len() != states
        {
            return Err(StreamError::InvalidConfig(format!(
                "StreamTables must describe the same states, air first (flags {}, render {}, \
                 cull_group {}, state_keys {})",
                states,
                tables.render.len(),
                tables.cull_group.len(),
                tables.state_keys.len()
            )));
        }
        let disk = match &config.disk {
            Some(disk) => Some(Arc::new(DiskCache::open(disk)?)),
            None => None,
        };
        let housekeeping = Housekeeping::start(disk.clone());
        let writes = disk
            .as_ref()
            .filter(|disk| disk.writable())
            .map(|_| housekeeping.writer());
        let (results, receiver) = crossbeam_channel::unbounded();
        let pumps = Pumps::new(config.pump_slice_ms);
        pumps.configure(config.mode, jobs.bulk_limit(), jobs.threads());
        let shared = Arc::new(Shared {
            queue: SharedQueue::default(),
            pumps,
            load: Load::default(),
            ctx: JobContext {
                backend,
                tables,
                disk,
                writes,
            },
            results,
            jobs,
            stopping: AtomicBool::new(false),
            #[cfg(test)]
            finish_delay_ms: std::sync::atomic::AtomicU64::new(0),
        });
        Ok(Self {
            shared,
            receiver,
            housekeeping,
            mode: config.mode,
            tracked: FxHashMap::default(),
            retired: FxHashMap::default(),
            groups: Vec::new(),
            stash: VecDeque::new(),
            stash_groups: 0,
            mem: MemCache::new(config.mem_cache_bytes),
            classes: ClassCache::new(config.class_cache_entries),
            generation: 0,
            next_seq: 1,
            epoch: 0,
            polls_since: 0,
            frame_hint: 0,
            unit_ms: UNIT_MS_START,
            samples: Vec::with_capacity(JOB_SAMPLES),
            sample_next: 0,
            fresh_samples: 0,
            job_ms_p50: 0.0,
            job_ms_p99: 0.0,
            counts: Counts::default(),
            trash: Vec::new(),
            dropped: Vec::new(),
            publish_buf: Vec::new(),
            candidates: Vec::new(),
            shut_down: false,
            forgotten: FxHashMap::default(),
        })
    }

    fn seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    // ---------------------------------------------------------------------------------------
    // Requests
    // ---------------------------------------------------------------------------------------

    /// A job for a new request, or a job answered at once by the class cache (its result goes
    /// to the stash).
    fn create(&mut self, request: BuildRequest) -> Arc<Job> {
        let seq = self.seq();
        let grid = request.grid;
        match request.kind {
            BuildKind::Single { key } => {
                let rev = request.revisions[0];
                if let Some((class, subtree_empty)) =
                    self.classes.void(ChunkKey::new(grid, key), rev)
                {
                    let items = vec![(
                        key,
                        rev,
                        BuildOutcome::Void {
                            class,
                            subtree_empty,
                        },
                    )];
                    return self.answer(request, seq, items, vec![Origin::Known]);
                }
                Arc::new(Job::pending(request, seq, 0, [None; 8], &self.shared.load))
            }
            BuildKind::Family { parent } => {
                let children = parent.children();
                let mut skip = 0_u8;
                let mut known = [None; 8];
                for (i, &child) in children.iter().enumerate() {
                    let snapshot = &request.snapshot;
                    if snapshot.quick_class(child) == Some(NodeClass::Empty)
                        || snapshot.quick_subtree_empty(child)
                    {
                        skip |= 1 << i;
                        continue;
                    }
                    known[i] = self
                        .classes
                        .void(ChunkKey::new(grid, child), request.revisions[i]);
                }
                let open = (0..8).any(|i| skip & (1 << i) == 0 && known[i].is_none());
                if open {
                    return Arc::new(Job::pending(request, seq, skip, known, &self.shared.load));
                }
                let mut items = Vec::new();
                let mut origins = Vec::new();
                for (i, &child) in children.iter().enumerate() {
                    if let Some((class, subtree_empty)) = known[i] {
                        items.push((
                            child,
                            request.revisions[i],
                            BuildOutcome::Void {
                                class,
                                subtree_empty,
                            },
                        ));
                        origins.push(Origin::Known);
                    }
                }
                self.answer(request, seq, items, origins)
            }
        }
    }

    /// A request answered without a job.
    fn answer(
        &mut self,
        request: BuildRequest,
        seq: u64,
        items: Vec<(LodKey, u64, BuildOutcome<B::Mesh>)>,
        origins: Vec<Origin>,
    ) -> Arc<Job> {
        let grid = request.grid;
        let job = Arc::new(Job::answered(request, seq));
        self.stash.push_back(Finished {
            key: job.delivery_key(),
            job: Some(Arc::clone(&job)),
            result: BuildResult {
                grid,
                group: None,
                items,
                ms: BuildMs::default(),
                source: BuildSource::Cache,
            },
            origins,
        });
        job
    }

    /// A request left the wanted set: cancel it, or keep it running (Deterministic mode, or a
    /// running or finished job, which may be revived).
    fn retire(&mut self, job: Arc<Job>) {
        let key: JobKey = (job.request.grid, job.request.kind, job.request.revisions);
        if matches!(self.mode, StreamMode::Deterministic { .. }) {
            if is_live(job.state()) {
                self.retired.insert(key, job);
            } else {
                self.discard(job);
            }
            return;
        }
        match job.state() {
            JobState::Pending => {
                self.counts.cancelled += 1;
                if job.try_cancel_pending(&self.shared.load) {
                    self.discard(job);
                } else {
                    // A pump took it in the meantime.
                    job.request_cancel();
                    self.retired.insert(key, job);
                }
            }
            JobState::Taken => {
                self.counts.cancelled += 1;
                job.request_cancel();
                self.retired.insert(key, job);
            }
            JobState::Finished => {
                self.retired.insert(key, job);
            }
            JobState::Delivered | JobState::Cancelled | JobState::Abandoned => self.discard(job),
        }
    }

    /// Drops a job reference; the last one goes to the housekeeping thread.
    fn discard(&mut self, job: Arc<Job>) {
        if Arc::strong_count(&job) == 1 {
            self.trash.push(job);
        }
    }

    fn flush_trash(&mut self) {
        if !self.trash.is_empty() {
            let trash = core::mem::take(&mut self.trash);
            self.housekeeping.defer(Box::new(trash));
        }
        if !self.dropped.is_empty() {
            let dropped = core::mem::take(&mut self.dropped);
            self.housekeeping.defer(Box::new(dropped));
        }
    }

    /// `K` for the current mode.
    fn k(&self) -> usize {
        if matches!(self.mode, StreamMode::Deterministic { .. }) {
            return K_DETERMINISTIC;
        }
        let tokens = f64::from(self.shared.pumps.limit());
        let unit = det::max(self.unit_ms, 0.01);
        det::clamp((1.5 * tokens * FRAME_MS / unit).ceil(), K_MIN, K_MAX) as usize
    }

    /// Swaps the `K` most urgent pending jobs into the shared queue and spawns tokens.
    fn publish(&mut self) {
        let mut next = core::mem::take(&mut self.publish_buf);
        if !matches!(self.mode, StreamMode::Inline) && self.undrained() <= MAX_UNDRAINED {
            let mut candidates = core::mem::take(&mut self.candidates);
            for tracked in self.tracked.values() {
                if tracked.job.state() == JobState::Pending {
                    candidates.push((
                        tracked.job.order(tracked.band, tracked.key),
                        Arc::clone(&tracked.job),
                    ));
                }
            }
            for job in self.retired.values() {
                // Deterministic mode: unwanted jobs still run, after every wanted one.
                if job.state() == JobState::Pending {
                    candidates.push((job.order(u8::MAX, u32::MAX), Arc::clone(job)));
                }
            }
            let k = self.k();
            select_urgent(&mut candidates, k, &mut next);
            self.candidates = candidates;
        }
        self.shared.queue.replace(&mut next);
        for job in next.drain(..) {
            self.discard(job);
        }
        self.publish_buf = next;
        pump::ensure_tokens(&self.shared);
    }

    // ---------------------------------------------------------------------------------------
    // Results
    // ---------------------------------------------------------------------------------------

    fn undrained(&self) -> usize {
        self.receiver.len() + self.stash.len()
    }

    /// Moves every finished result from the channel into the stash.
    fn drain_channel(&mut self) {
        while let Ok(finished) = self.receiver.try_recv() {
            self.receive(finished);
        }
    }

    /// Stashes a result that came over the channel; one of a removed grid's job is dropped on
    /// the housekeeping thread instead.
    fn receive(&mut self, finished: Finished<B::Mesh>) {
        let forgotten = finished.job.as_ref().is_some_and(|job| {
            self.forgotten
                .get(&job.request.grid)
                .is_some_and(|&below| job.seq < below)
        });
        if forgotten {
            self.housekeeping.defer(Box::new(finished));
        } else {
            self.stash.push_back(finished);
        }
    }

    /// Collects finished edit-group jobs; waits for the groups `wait` names. A group whose
    /// jobs all ended goes to the stash as one result.
    fn collect_groups(&mut self, wait: &dyn Fn(u64) -> bool) {
        let mut i = 0;
        while i < self.groups.len() {
            let block = wait(self.groups[i].publish_frame);
            for part in &mut self.groups[i].parts {
                if part.done.is_some() {
                    continue;
                }
                let taken = if block {
                    part.handle.take().map(JobHandle::wait)
                } else {
                    let taken = part.handle.as_ref().and_then(JobHandle::try_take);
                    if taken.is_some() {
                        part.handle = None;
                    }
                    taken
                };
                match taken {
                    Some(Ok(done)) => part.done = Some(done),
                    Some(Err(error)) => part.done = Some(failed_part(&part.members, &error)),
                    None => {}
                }
            }
            if self.groups[i].parts.iter().all(|part| part.done.is_some()) {
                let group = self.groups.remove(i);
                self.stash_group(group);
            } else {
                i += 1;
            }
        }
    }

    fn stash_group(&mut self, group: GroupFlight<B::Mesh>) {
        let mut items = Vec::new();
        let mut origins = Vec::new();
        let mut ms = BuildMs::default();
        for part in group.parts {
            let Some(done) = part.done else {
                continue;
            };
            items.extend(done.items);
            origins.extend(done.origins);
            ms.classify += done.ms.classify;
            ms.fill += done.ms.fill;
            ms.mesh += done.ms.mesh;
            ms.prepare += done.ms.prepare;
            ms.total = det::max(ms.total, done.ms.total);
        }
        let source = job::source_of(&origins);
        self.stash_groups += 1;
        self.stash.push_back(Finished {
            key: DeliveryKey {
                publish_frame: group.publish_frame,
                grid: group.grid,
                key: group.key,
                rank: 0,
                seq: group.id,
            },
            job: None,
            result: BuildResult {
                grid: group.grid,
                group: Some(group.id),
                items,
                ms,
                source,
            },
            origins,
        });
    }

    /// Hands one result to the frame thread: statistics, the class cache, the job's state.
    fn deliver(&mut self, finished: Finished<B::Mesh>, out: &mut Vec<BuildResult<B::Mesh>>) {
        let Finished {
            job,
            result,
            origins,
            ..
        } = finished;
        if result.group.is_some() {
            self.stash_groups = self.stash_groups.saturating_sub(1);
        }
        let mut built = false;
        for (index, (key, rev, outcome)) in result.items.iter().enumerate() {
            let origin = origins.get(index).copied().unwrap_or(Origin::Built);
            if origin != Origin::Known
                && let Some(entry) = ClassEntry::of(*rev, outcome)
            {
                self.classes.put(ChunkKey::new(result.grid, *key), entry);
            }
            if origin == Origin::Known {
                continue;
            }
            built |= origin == Origin::Built;
            self.counts.completed += 1;
            match outcome {
                BuildOutcome::Void { .. } => self.counts.void_job += 1,
                BuildOutcome::Mesh { summary, .. } => {
                    self.counts.non_empty += 1;
                    if summary.regular_quads == 0 {
                        self.counts.dormant += 1;
                    }
                }
                BuildOutcome::Failed(_) => self.counts.failed += 1,
            }
        }
        if built {
            self.sample(result.ms.total);
        }
        out.push(result);
        if let Some(job) = job {
            job.mark_delivered();
            self.discard(job);
        }
    }

    fn sample(&mut self, total_ms: f32) {
        let ms = f64::from(total_ms);
        self.unit_ms += UNIT_MS_WEIGHT * (ms - self.unit_ms);
        if self.samples.len() < JOB_SAMPLES {
            self.samples.push(total_ms);
        } else {
            self.samples[self.sample_next] = total_ms;
        }
        self.sample_next = (self.sample_next + 1) % JOB_SAMPLES;
        self.fresh_samples += 1;
        if self.fresh_samples >= JOB_SAMPLES_REFRESH || self.samples.len() < JOB_SAMPLES_REFRESH {
            self.fresh_samples = 0;
            let mut sorted = self.samples.clone();
            sorted.sort_by(f32::total_cmp);
            let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
            self.job_ms_p50 = at(0.5);
            self.job_ms_p99 = at(0.99);
        }
    }

    fn poll_realtime(&mut self, out: &mut Vec<BuildResult<B::Mesh>>, max: usize) {
        self.collect_groups(&|_| false);
        self.drain_channel();
        let mut handed = 0;
        // Edit-group results first (I11: at most 2 frames after the receipt), the others in the
        // order they finished: one turn of the stash keeps their order.
        if self.stash_groups > 0 {
            for _ in 0..self.stash.len() {
                let Some(finished) = self.stash.pop_front() else {
                    break;
                };
                if finished.result.group.is_some() && handed < max {
                    self.deliver(finished, out);
                    handed += 1;
                } else {
                    self.stash.push_back(finished);
                }
            }
        }
        while handed < max {
            let Some(finished) = self.stash.pop_front() else {
                break;
            };
            self.deliver(finished, out);
            handed += 1;
        }
        pump::ensure_tokens(&self.shared);
    }

    fn poll_inline(&mut self, out: &mut Vec<BuildResult<B::Mesh>>) {
        let mut runnable: Vec<Arc<Job>> = self
            .tracked
            .values()
            .map(|t| Arc::clone(&t.job))
            .chain(self.retired.values().cloned())
            .filter(|job| job.state() == JobState::Pending)
            .collect();
        runnable.sort_by_key(|job| job.delivery_key());
        for job in &runnable {
            if job.try_take(&self.shared.load) {
                job::execute(&self.shared, job);
            }
        }
        drop(runnable);
        self.collect_groups(&|_| true);
        self.drain_channel();
        let mut all: Vec<Finished<B::Mesh>> = self.stash.drain(..).collect();
        all.sort_by_key(|finished| finished.key);
        for finished in all {
            self.deliver(finished, out);
        }
    }

    fn poll_deterministic(&mut self, out: &mut Vec<BuildResult<B::Mesh>>, latency: u32) {
        self.polls_since += 1;
        let now = (self.epoch + self.polls_since).max(self.frame_hint);
        let latency = u64::from(latency);
        let due = move |frame: u64| frame.saturating_add(latency) <= now;
        let mut waiting: Vec<Arc<Job>> = self
            .tracked
            .values()
            .map(|t| Arc::clone(&t.job))
            .chain(self.retired.values().cloned())
            .filter(|job| {
                due(job.request.publish_frame)
                    && matches!(job.state(), JobState::Pending | JobState::Taken)
            })
            .collect();
        waiting.sort_by_key(|job| job.delivery_key());
        loop {
            // Run what no pump took yet: progress does not depend on free workers.
            for job in &waiting {
                if job.state() == JobState::Pending && job.try_take(&self.shared.load) {
                    job::execute(&self.shared, job);
                }
            }
            self.drain_channel();
            waiting.retain(|job| matches!(job.state(), JobState::Pending | JobState::Taken));
            if waiting.is_empty() {
                break;
            }
            match self.receiver.recv_timeout(DETERMINISTIC_WAIT) {
                Ok(finished) => self.receive(finished),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(waiting);
        self.collect_groups(&due);
        self.drain_channel();
        let mut ready = Vec::new();
        let mut later = VecDeque::with_capacity(self.stash.len());
        for finished in self.stash.drain(..) {
            if due(finished.key.publish_frame) {
                ready.push(finished);
            } else {
                later.push_back(finished);
            }
        }
        self.stash = later;
        ready.sort_by_key(|finished| finished.key);
        for finished in ready {
            self.deliver(finished, out);
        }
    }

    /// Removes retired jobs whose result was handed out or that will never deliver.
    fn sweep_retired(&mut self) {
        let mut gone = Vec::new();
        self.retired.retain(|_, job| {
            if is_live(job.state()) {
                true
            } else {
                gone.push(Arc::clone(job));
                false
            }
        });
        for job in gone {
            self.discard(job);
        }
    }
}

/// Failed items for the members of an edit-group job that ended without a result.
fn failed_part<M>(members: &[(LodKey, u64)], error: &JobError) -> GroupPart<M> {
    GroupPart {
        items: members
            .iter()
            .map(|&(key, rev)| {
                (
                    key,
                    rev,
                    BuildOutcome::Failed(format!("the edit-group job ended: {error}")),
                )
            })
            .collect(),
        origins: vec![Origin::Built; members.len()],
        ms: BuildMs::default(),
    }
}

impl<B: MeshBackend> Produce<B::Mesh> for Producer<B> {
    fn set_wanted(&mut self, epoch: u64, wanted: &mut Vec<BuildRequest>) {
        if self.shut_down {
            wanted.clear();
            return;
        }
        self.epoch = epoch;
        self.polls_since = 0;
        self.generation += 1;
        let generation = self.generation;
        for request in wanted.drain(..) {
            let id: Identity = (request.grid, request.kind);
            if let Some(tracked) = self.tracked.get_mut(&id) {
                if tracked.seen == generation {
                    // Listed twice: the first entry counts.
                    continue;
                }
                if tracked.job.request.revisions == request.revisions {
                    let state = tracked.job.state();
                    // A prefetch family stays wanted while its parent's ramp runs, although
                    // its results can only go to the memory cache (its nodes do not exist
                    // yet): it is built once. A real split of the same family (a band below
                    // 3) is built again if the frame thread still wants it.
                    let prefetched = state == JobState::Delivered
                        && request.band >= PREFETCH_BAND
                        && matches!(request.kind, BuildKind::Family { .. });
                    if is_live(state) || prefetched {
                        if prefetched && tracked.seen + 1 == generation {
                            self.counts.prefetch_kept += 1;
                        }
                        tracked.seen = generation;
                        tracked.band = request.band;
                        tracked.key = request.key;
                        continue;
                    }
                    if state == JobState::Delivered {
                        self.counts.rebuilt_while_wanted += 1;
                    }
                }
                if let Some(old) = self.tracked.remove(&id) {
                    self.retire(old.job);
                }
            }
            let (band, key) = (request.band, request.key);
            let job_key: JobKey = (request.grid, request.kind, request.revisions);
            let job = match self.retired.remove(&job_key) {
                // Wanted again before its job ended: revive it.
                Some(job) if is_live(job.state()) => {
                    job.clear_cancel();
                    job
                }
                Some(job) => {
                    self.discard(job);
                    self.create(request)
                }
                None => self.create(request),
            };
            self.tracked.insert(
                id,
                Tracked {
                    job,
                    band,
                    key,
                    seen: generation,
                },
            );
        }
        let mut unwanted = Vec::new();
        self.tracked.retain(|_, tracked| {
            if tracked.seen == generation {
                true
            } else {
                unwanted.push(Arc::clone(&tracked.job));
                false
            }
        });
        for job in unwanted {
            self.retire(job);
        }
        self.sweep_retired();
        self.publish();
        self.flush_trash();
    }

    fn request_group(&mut self, group: u64, members: Vec<BuildRequest>) {
        if self.shut_down {
            return;
        }
        let Some(first) = members.first() else {
            return;
        };
        let grid = first.grid;
        let publish_frame = members.iter().map(|m| m.publish_frame).max().unwrap_or(0);
        let key = members
            .iter()
            .map(|m| m.kind.key())
            .min()
            .unwrap_or(first.kind.key());
        self.frame_hint = self.frame_hint.max(publish_frame);
        let mut flight = GroupFlight {
            id: group,
            grid,
            publish_frame,
            key,
            parts: Vec::new(),
        };
        if matches!(self.mode, StreamMode::Inline) {
            let part = job::build_group_part(&self.shared.ctx, &members, self.shared.stopping());
            flight.parts.push(PartFlight {
                members: Vec::new(),
                handle: None,
                done: Some(part),
            });
            self.stash_group(flight);
            return;
        }
        let mut members = members;
        while !members.is_empty() {
            let rest = members.split_off(members.len().min(GROUP_KEYS_PER_JOB));
            let part = core::mem::replace(&mut members, rest);
            let keys = part
                .iter()
                .map(|m| (m.kind.key(), m.revisions[0]))
                .collect();
            let shared = Arc::clone(&self.shared);
            let handle = self
                .shared
                .jobs
                .spawn(Priority::new(JobClass::Interactive, 0), move |_cancel| {
                    job::build_group_part(&shared.ctx, &part, shared.stopping())
                });
            flight.parts.push(PartFlight {
                members: keys,
                handle: Some(handle),
                done: None,
            });
        }
        self.groups.push(flight);
    }

    fn poll(&mut self, out: &mut Vec<BuildResult<B::Mesh>>, max: usize) {
        if self.shut_down {
            return;
        }
        match self.mode {
            StreamMode::Inline => self.poll_inline(out),
            StreamMode::Deterministic { latency_frames } => {
                self.poll_deterministic(out, latency_frames);
            }
            StreamMode::Realtime | StreamMode::Settle => self.poll_realtime(out, max),
        }
        self.flush_trash();
    }

    fn cached(&mut self, key: ChunkKey, revision: u64) -> Option<CachedMesh<B::Mesh>> {
        let hit = self.mem.get(key, revision);
        if hit.is_some() {
            self.counts.mem_hits += 1;
        }
        hit
    }

    fn keep(&mut self, key: ChunkKey, entry: CachedMesh<B::Mesh>) {
        self.mem.put(key, entry, &mut self.dropped);
        if self.dropped.len() >= DROP_BATCH {
            self.flush_trash();
        }
    }

    fn invalidate(&mut self, key: ChunkKey) {
        self.mem.invalidate(key, &mut self.dropped);
        self.classes.invalidate(key);
        if self.dropped.len() >= DROP_BATCH {
            self.flush_trash();
        }
    }

    fn forget_grid(&mut self, grid: GridId) {
        if self.shut_down {
            return;
        }
        // Every job made so far for `grid` belongs to the removed grid: results of the ones that
        // still run are dropped when they arrive.
        self.forgotten.insert(grid, self.next_seq);
        let mut jobs: Vec<Arc<Job>> = Vec::new();
        self.tracked.retain(|id, tracked| {
            let keep = id.0 != grid;
            if !keep {
                jobs.push(Arc::clone(&tracked.job));
            }
            keep
        });
        self.retired.retain(|key, job| {
            let keep = key.0 != grid;
            if !keep {
                jobs.push(Arc::clone(job));
            }
            keep
        });
        for job in jobs {
            if !job.try_cancel_pending(&self.shared.load) {
                job.request_cancel();
            }
            self.discard(job);
        }
        // Edit groups: their jobs end on their own; nobody waits for them.
        let (gone, kept): (Vec<_>, Vec<_>) = core::mem::take(&mut self.groups)
            .into_iter()
            .partition(|flight| flight.grid == grid);
        self.groups = kept;
        if !gone.is_empty() {
            self.housekeeping.defer(Box::new(gone));
        }
        // Results not handed out yet.
        self.drain_channel();
        let mut stale = Vec::new();
        for _ in 0..self.stash.len() {
            let Some(finished) = self.stash.pop_front() else {
                break;
            };
            if finished.result.grid == grid {
                if finished.result.group.is_some() {
                    self.stash_groups = self.stash_groups.saturating_sub(1);
                }
                stale.push(finished);
            } else {
                self.stash.push_back(finished);
            }
        }
        if !stale.is_empty() {
            self.housekeeping.defer(Box::new(stale));
        }
        self.mem.forget_grid(grid, &mut self.dropped);
        self.classes.forget_grid(grid);
        self.flush_trash();
    }

    fn defer_drop(&mut self, item: Box<dyn Send>) {
        self.housekeeping.defer(item);
    }

    fn set_mode(&mut self, mode: StreamMode) {
        let was_deterministic = matches!(self.mode, StreamMode::Deterministic { .. });
        self.mode = mode;
        self.shared.pumps.configure(
            mode,
            self.shared.jobs.bulk_limit(),
            self.shared.jobs.threads(),
        );
        if was_deterministic && !matches!(mode, StreamMode::Deterministic { .. }) {
            // Unwanted jobs are no longer delivered on schedule: cancel the ones not started.
            let retired: Vec<Arc<Job>> = self.retired.values().cloned().collect();
            for job in retired {
                if job.try_cancel_pending(&self.shared.load) {
                    self.counts.cancelled += 1;
                }
            }
            self.sweep_retired();
        }
        if matches!(mode, StreamMode::Inline) {
            let mut none = Vec::new();
            self.shared.queue.replace(&mut none);
            for job in none {
                self.discard(job);
            }
        } else {
            pump::ensure_tokens(&self.shared);
        }
        self.flush_trash();
    }

    fn stats(&self) -> ProduceStats {
        let (disk_hits, disk_misses, disk_corrupt) =
            self.shared.ctx.disk.as_ref().map_or((0, 0, 0), |disk| {
                let (hits, misses, corrupt, _) = disk.counters();
                (hits, misses, corrupt)
            });
        ProduceStats {
            queued: self.shared.load.pending.load(Ordering::Acquire),
            running: self.shared.load.running.load(Ordering::Acquire),
            undrained: u32::try_from(self.undrained()).unwrap_or(u32::MAX),
            groups: u32::try_from(self.groups.len()).unwrap_or(u32::MAX) + self.stash_groups,
            completed: self.counts.completed,
            non_empty: self.counts.non_empty,
            void_job: self.counts.void_job,
            dormant: self.counts.dormant,
            cancelled: self.counts.cancelled,
            failed: self.counts.failed,
            mem_hits: self.counts.mem_hits,
            disk_hits,
            disk_misses,
            disk_corrupt,
            disk_writes_dropped: self.housekeeping.dropped_writes(),
            job_ms_p50: self.job_ms_p50,
            job_ms_p99: self.job_ms_p99,
            unit_ms: self.unit_ms as f32,
        }
    }

    fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.shared.stopping.store(true, Ordering::Release);
        let mut published = Vec::new();
        self.shared.queue.replace(&mut published);
        self.trash.extend(published);
        let tracked: Vec<Arc<Job>> = self.tracked.drain().map(|(_, t)| t.job).collect();
        let retired: Vec<Arc<Job>> = self.retired.drain().map(|(_, job)| job).collect();
        for job in tracked.into_iter().chain(retired) {
            if !job.try_cancel_pending(&self.shared.load) {
                job.request_cancel();
            }
            self.trash.push(job);
        }
        // Edit-group jobs see the flag and fail their remaining members; nobody waits.
        let groups = core::mem::take(&mut self.groups);
        self.housekeeping.defer(Box::new(groups));
        self.drain_channel();
        let stash: Vec<Finished<B::Mesh>> = self.stash.drain(..).collect();
        self.housekeeping.defer(Box::new(stash));
        self.mem.clear(&mut self.dropped);
        self.flush_trash();
        log::debug!(
            "cp-stream: production shut down ({} class-cache answers, {} memory hits, {} disk \
             writes done, {} dropped, {} frames of kept prefetch, {} rebuilds of delivered \
             requests)",
            self.classes.hits(),
            self.counts.mem_hits,
            self.housekeeping.written(),
            self.housekeeping.dropped_writes(),
            self.counts.prefetch_kept,
            self.counts.rebuilt_while_wanted
        );
        self.housekeeping.stop();
    }
}

impl<B: MeshBackend> Drop for Producer<B> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    //! Worlds, tables, backends and requests of the unit tests.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::time::Duration;

    use cp_core::block::{BlockFlags, BlockRender, LodClass, LodInfo, RenderClass};
    use cp_core::coords::{CHUNK_SIZE, ChunkKey, LodKey};
    use cp_core::face::Orientation;
    use cp_core::ids::{BlockStateId, BodyId, GridId, MaterialId};
    use cp_core::math::{IAabb, IVec3};
    use cp_mesh::ChunkMesh;
    use cp_voxel::{
        BaseSource, Cancelled, GeneratorIdentity, NodeClass, SourceShape, VoxelSnapshot,
        VoxelTables, VoxelWorld, WorldConfig, region_volume,
    };
    use cp_worldgen::{HillsConfig, HillsSource, PaletteKeys, TerrainPalette};

    use crate::config::StreamTables;
    use crate::seam::{BuildKind, BuildRequest};
    use crate::sink::MeshBackend;

    /// A unique directory under the system's temporary directory, removed on drop.
    pub(crate) struct TempDir(PathBuf);

    impl TempDir {
        pub(crate) fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("cp-stream-unit-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// States of the small tables: air, stone, leaves, water.
    pub(crate) fn stream_tables() -> StreamTables {
        let flags: Vec<BlockFlags> = vec![
            BlockFlags::empty(),
            BlockFlags::SOLID | BlockFlags::OPAQUE,
            BlockFlags::SOLID | BlockFlags::CUTOUT,
            BlockFlags::FLUID,
        ];
        let render = vec![
            BlockRender::NONE,
            BlockRender::oriented(RenderClass::Cube, [MaterialId(1); 6], Orientation::IDENTITY),
            BlockRender::oriented(
                RenderClass::Cutout,
                [MaterialId(2); 6],
                Orientation::IDENTITY,
            ),
            BlockRender::oriented(
                RenderClass::Fluid,
                [MaterialId(3); 6],
                Orientation::IDENTITY,
            ),
        ];
        StreamTables {
            flags: Arc::from(flags),
            render: Arc::from(render),
            cull_group: Arc::from([0_u16, 0, 0, 1]),
            state_keys: Arc::from([
                Box::<str>::from("test:air"),
                Box::from("test:stone"),
                Box::from("test:leaves"),
                Box::from("test:water"),
            ]),
            content_hash: 0x5eed,
        }
    }

    /// The voxel tables of [`stream_tables`].
    pub(crate) fn voxel_tables() -> VoxelTables {
        let stream = stream_tables();
        let lod: Vec<LodInfo> = (0..4_u32)
            .map(|id| LodInfo {
                class: match id {
                    0 => LodClass::Empty,
                    3 => LodClass::Fluid,
                    _ => LodClass::Solid,
                },
                proxy: BlockStateId(id),
            })
            .collect();
        VoxelTables::new(Arc::clone(&stream.flags), Arc::from(lod))
    }

    /// A cube of stone around `centre`: a cell is stone iff its centre lies strictly within
    /// `half` m of `centre` on every axis. Exact classes and a declared shape.
    pub(crate) struct ShapedCube {
        identity: GeneratorIdentity,
        centre: IVec3,
        half: i32,
        /// Extra margin of the declared hull in m (0: the hull is tight).
        margin: i32,
    }

    impl ShapedCube {
        pub(crate) fn land(half: i32) -> Self {
            let mut source = Self::new(IVec3::ZERO, half);
            source.identity.key = "cubeplanet:cube_land".into();
            source
        }

        pub(crate) fn new(centre: IVec3, half: i32) -> Self {
            Self::with_margin(centre, half, 0)
        }

        /// A cube whose declared hull is `margin` m larger than the stone: the air within the
        /// margin is not quick-Empty.
        pub(crate) fn with_margin(centre: IVec3, half: i32, margin: i32) -> Self {
            Self {
                identity: GeneratorIdentity {
                    key: "test:shaped_cube".into(),
                    version: 1,
                    seed: u64::from(half.unsigned_abs()),
                    macro_hash: 0,
                },
                centre,
                half,
                margin,
            }
        }

        fn inside(&self, axis: usize, doubled: i64) -> bool {
            let c = 2 * i64::from(self.centre[axis]);
            let h = 2 * i64::from(self.half);
            c - h < doubled && doubled < c + h
        }

        fn span(key: LodKey, axis: usize) -> (i64, i64) {
            let cell = i64::from(key.cell_size());
            let first = i64::from(key.pos[axis]) * i64::from(CHUNK_SIZE);
            ((2 * first + 1) * cell, (2 * (first + 31) + 1) * cell)
        }
    }

    impl BaseSource for ShapedCube {
        fn identity(&self) -> &GeneratorIdentity {
            &self.identity
        }

        fn fill(
            &self,
            level: u8,
            region: IAabb,
            out: &mut [BlockStateId],
            cancel: &dyn Fn() -> bool,
        ) -> Result<(), Cancelled> {
            assert_eq!(out.len(), region_volume(region));
            let cell = i64::from(1_i32 << level);
            let size = region.size();
            for z in region.min.z..region.max.z {
                for x in region.min.x..region.max.x {
                    // One column at a time, polling the cancel callback per column.
                    if cancel() {
                        return Err(Cancelled);
                    }
                    for y in region.min.y..region.max.y {
                        let stone = [x, y, z]
                            .iter()
                            .enumerate()
                            .all(|(axis, &k)| self.inside(axis, (2 * i64::from(k) + 1) * cell));
                        let local = IVec3::new(x, y, z) - region.min;
                        let index = local.x as usize
                            + local.z as usize * size.x as usize
                            + local.y as usize * (size.x * size.z) as usize;
                        out[index] = if stone {
                            BlockStateId(1)
                        } else {
                            BlockStateId::AIR
                        };
                    }
                }
            }
            Ok(())
        }

        fn classify(&self, key: LodKey) -> NodeClass {
            let mut all = true;
            for axis in 0..3 {
                let (first, last) = Self::span(key, axis);
                let c = 2 * i64::from(self.centre[axis]);
                let h = 2 * i64::from(self.half);
                if last <= c - h || first >= c + h {
                    return NodeClass::Empty;
                }
                all &= self.inside(axis, first) && self.inside(axis, last);
            }
            if all {
                NodeClass::Opaque
            } else {
                NodeClass::Mixed
            }
        }

        fn subtree_empty(&self, key: LodKey) -> bool {
            let b = key.aabb_voxels();
            (0..3).any(|axis| {
                b.max[axis] <= self.centre[axis] - self.half
                    || b.min[axis] >= self.centre[axis] + self.half
            })
        }

        fn shape(&self) -> Option<SourceShape> {
            Some(SourceShape {
                core: IAabb::new(
                    self.centre - IVec3::splat(self.half - 1),
                    self.centre + IVec3::splat(self.half - 1),
                ),
                hull: IAabb::new(
                    self.centre - IVec3::splat(self.half + self.margin),
                    self.centre + IVec3::splat(self.half + self.margin),
                ),
            })
        }
    }

    /// A 2 km cube of stone whose top face lies at y = 992 (cells below it are stone).
    pub(crate) fn shaped_world() -> VoxelWorld {
        VoxelWorld::new(
            Arc::new(ShapedCube::new(IVec3::new(0, -8, 0), 1000)),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        )
    }

    /// [`shaped_world`] with a hull 64 m larger than the stone.
    pub(crate) fn loose_world() -> VoxelWorld {
        VoxelWorld::new(
            Arc::new(ShapedCube::with_margin(IVec3::new(0, -8, 0), 1000, 64)),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        )
    }

    /// A level-1 parent across the top face of [`shaped_world`]: its lower children are
    /// stone, its upper ones air.
    pub(crate) fn surface_parent() -> LodKey {
        LodKey::new(1, IVec3::new(0, 15, 0))
    }

    /// A snapshot of a world without any solid cell.
    pub(crate) fn empty_snapshot() -> Arc<VoxelSnapshot> {
        let world = VoxelWorld::new(
            Arc::new(ShapedCube::new(IVec3::ZERO, 0)),
            voxel_tables(),
            WorldConfig::for_root_level(6),
        );
        Arc::new(world.snapshot())
    }

    /// A request of `kind` on `snapshot`: revisions 0, band 0, no disk, published at frame 1.
    pub(crate) fn request(
        grid: GridId,
        kind: BuildKind,
        snapshot: &Arc<VoxelSnapshot>,
    ) -> BuildRequest {
        BuildRequest {
            grid,
            cube: None,
            kind,
            snapshot: Arc::clone(snapshot),
            revisions: [0; 8],
            band: 0,
            key: 0,
            disk: false,
            publish_frame: 1,
            cache_salt: None,
        }
    }

    /// `n` family requests on the top face of [`shaped_world`], each with real work.
    pub(crate) fn family_requests(n: usize) -> Vec<BuildRequest> {
        let snapshot = Arc::new(shaped_world().snapshot());
        let grid = GridId::Body(BodyId(9));
        (0..n)
            .map(|i| {
                let parent = LodKey::new(1, IVec3::new(i as i32 % 8 - 4, 15, i as i32 / 8 - 4));
                let mut request = request(grid, BuildKind::Family { parent }, &snapshot);
                request.key = i as u32;
                request
            })
            .collect()
    }

    /// The persistent keys of the hills test registry, sorted (like the content registry).
    const HILLS_KEYS: [&str; 19] = [
        "test:air",
        "test:clay",
        "test:dirt",
        "test:grass",
        "test:gravel",
        "test:leaves",
        "test:leaves_birch",
        "test:leaves_cherry",
        "test:leaves_spruce",
        "test:limestone",
        "test:log",
        "test:log_birch",
        "test:log_cherry",
        "test:log_spruce",
        "test:sand",
        "test:slate",
        "test:snow",
        "test:stone",
        "test:water",
    ];

    fn hills_flags() -> Vec<BlockFlags> {
        HILLS_KEYS
            .iter()
            .map(|key| match *key {
                "test:air" => BlockFlags::empty(),
                "test:water" => BlockFlags::FLUID,
                k if k.starts_with("test:leaves") => BlockFlags::SOLID | BlockFlags::CUTOUT,
                k if k.starts_with("test:log") => {
                    BlockFlags::SOLID | BlockFlags::OPAQUE | BlockFlags::STRUCTURAL
                }
                _ => BlockFlags::SOLID | BlockFlags::OPAQUE,
            })
            .collect()
    }

    /// Stream tables of the hills registry.
    pub(crate) fn hills_tables() -> StreamTables {
        let render: Vec<BlockRender> = HILLS_KEYS
            .iter()
            .enumerate()
            .map(|(id, key)| {
                let class = match *key {
                    "test:air" => return BlockRender::NONE,
                    "test:water" => RenderClass::Fluid,
                    k if k.starts_with("test:leaves") => RenderClass::Cutout,
                    _ => RenderClass::Cube,
                };
                BlockRender::oriented(class, [MaterialId(id as u16); 6], Orientation::IDENTITY)
            })
            .collect();
        let cull: Vec<u16> = HILLS_KEYS
            .iter()
            .map(|key| u16::from(*key == "test:water"))
            .collect();
        StreamTables {
            flags: Arc::from(hills_flags()),
            render: Arc::from(render),
            cull_group: Arc::from(cull),
            state_keys: Arc::from(
                HILLS_KEYS
                    .iter()
                    .map(|k| Box::<str>::from(*k))
                    .collect::<Vec<_>>(),
            ),
            content_hash: 0x4111,
        }
    }

    /// The hills plane of the E2 scenes on the test registry.
    pub(crate) fn hills_world(seed: u64) -> VoxelWorld {
        let keys = PaletteKeys {
            keys: [
                "test:grass",
                "test:dirt",
                "test:stone",
                "test:sand",
                "test:gravel",
                "test:snow",
                "test:water",
                "test:log",
                "test:leaves",
                "test:log_birch",
                "test:leaves_birch",
                "test:log_spruce",
                "test:leaves_spruce",
                "test:log_cherry",
                "test:leaves_cherry",
                "test:clay",
                "test:slate",
                "test:limestone",
            ],
        };
        let palette = TerrainPalette::resolve(&keys, |key| {
            HILLS_KEYS
                .iter()
                .position(|&k| k == key)
                .map(|index| BlockStateId(index as u32))
        })
        .expect("the hills registry has every palette key");
        let flags = hills_flags();
        let source = HillsSource::new(seed, HillsConfig::default(), palette, &flags)
            .expect("the default hills are valid");
        let lod: Vec<LodInfo> = HILLS_KEYS
            .iter()
            .enumerate()
            .map(|(id, key)| LodInfo {
                class: match *key {
                    "test:air" => LodClass::Empty,
                    "test:water" => LodClass::Fluid,
                    _ => LodClass::Solid,
                },
                proxy: BlockStateId(id as u32),
            })
            .collect();
        VoxelWorld::new(
            Arc::new(source),
            VoxelTables::new(Arc::from(flags), Arc::from(lod)),
            WorldConfig::default(),
        )
    }

    /// The handle a [`RecordingBackend`] gives for a mesh.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub(crate) struct Recorded(pub usize);

    /// Keeps a copy of every mesh it prepares; panics for one chosen key.
    #[derive(Default)]
    pub(crate) struct RecordingBackend {
        meshes: Mutex<Vec<(ChunkKey, ChunkMesh)>>,
        panic_on: Mutex<Option<LodKey>>,
    }

    impl RecordingBackend {
        pub(crate) fn mesh(&self, id: usize) -> Option<ChunkMesh> {
            self.meshes
                .lock()
                .unwrap()
                .get(id)
                .map(|(_, mesh)| mesh.clone())
        }

        pub(crate) fn prepared(&self) -> Vec<LodKey> {
            self.meshes
                .lock()
                .unwrap()
                .iter()
                .map(|(key, _)| key.lod)
                .collect()
        }

        pub(crate) fn panic_on(&self, key: LodKey) {
            *self.panic_on.lock().unwrap() = Some(key);
        }
    }

    impl MeshBackend for RecordingBackend {
        type Mesh = Recorded;

        fn prepare(&self, key: ChunkKey, mesh: &ChunkMesh) -> Result<Recorded, String> {
            if *self.panic_on.lock().unwrap() == Some(key.lod) {
                panic!("the recording backend refuses {key:?}");
            }
            let mut meshes = self.meshes.lock().unwrap();
            meshes.push((key, mesh.clone()));
            Ok(Recorded(meshes.len() - 1))
        }

        fn bytes(_mesh: &Recorded) -> u64 {
            64
        }
    }

    /// Takes `delay` per prepare and counts how many prepares run at once.
    pub(crate) struct SlowBackend {
        delay: Duration,
        calls: AtomicU64,
        current: AtomicU32,
        max: AtomicU32,
    }

    impl SlowBackend {
        pub(crate) fn new(delay: Duration) -> Self {
            Self {
                delay,
                calls: AtomicU64::new(0),
                current: AtomicU32::new(0),
                max: AtomicU32::new(0),
            }
        }

        pub(crate) fn calls(&self) -> u64 {
            self.calls.load(Ordering::Acquire)
        }

        pub(crate) fn max_concurrent(&self) -> u32 {
            self.max.load(Ordering::Acquire)
        }
    }

    impl MeshBackend for SlowBackend {
        type Mesh = u64;

        fn prepare(&self, _key: ChunkKey, mesh: &ChunkMesh) -> Result<u64, String> {
            let now = self.current.fetch_add(1, Ordering::AcqRel) + 1;
            self.max.fetch_max(now, Ordering::AcqRel);
            if self.delay < Duration::from_millis(1) {
                // Short delays spin: sleeps round up to the timer granularity (Windows).
                let start = std::time::Instant::now();
                while start.elapsed() < self.delay {
                    std::hint::spin_loop();
                }
            } else {
                std::thread::sleep(self.delay);
            }
            self.calls.fetch_add(1, Ordering::AcqRel);
            self.current.fetch_sub(1, Ordering::AcqRel);
            Ok(mesh.quads.len() as u64)
        }

        fn bytes(mesh: &u64) -> u64 {
            64 + 8 * mesh
        }
    }
}

// The tests print what they measure (as the other crates' measurement tests do).
#[cfg(test)]
#[allow(clippy::print_stdout)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use cp_core::coords::{ChunkKey, LodKey};
    use cp_core::ids::{BodyId, GridId};
    use cp_core::math::IVec3;
    use cp_jobs::{JobSystem, WorkerPolicy};
    use cp_voxel::NodeClass;

    use super::tests_support::{
        RecordingBackend, ShapedCube, SlowBackend, family_requests, loose_world, request,
        shaped_world, stream_tables, surface_parent, voxel_tables,
    };
    use super::*;
    use crate::seam::{BuildOutcome, MeshSummary};

    const GRID: GridId = GridId::Body(BodyId(9));

    fn producer<B: MeshBackend>(
        jobs: &JobSystem,
        backend: B,
        mode: StreamMode,
    ) -> (Producer<B>, Arc<B>) {
        let backend = Arc::new(backend);
        let config = StreamConfig {
            mode,
            ..StreamConfig::default()
        };
        let producer = Producer::new(
            &config,
            jobs.spawner(),
            Arc::clone(&backend),
            stream_tables(),
        )
        .expect("a producer");
        (producer, backend)
    }

    fn wait_for<B: MeshBackend>(
        producer: &mut Producer<B>,
        count: usize,
    ) -> Vec<BuildResult<B::Mesh>> {
        let start = Instant::now();
        let mut out = Vec::new();
        while out.len() < count && start.elapsed() < Duration::from_secs(60) {
            producer.poll(&mut out, usize::MAX);
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    #[test]
    fn pending_cancels_never_run() {
        // One worker, busy with a long job: everything published waits.
        let jobs = JobSystem::with_policy(WorkerPolicy::new(1, 1), "cancel-test");
        let blocker = jobs.spawn(
            cp_jobs::Priority::new(cp_jobs::JobClass::Critical, 0),
            |_| std::thread::sleep(Duration::from_millis(300)),
        );
        std::thread::sleep(Duration::from_millis(20));
        let (mut producer, backend) = producer(
            &jobs,
            SlowBackend::new(Duration::from_micros(50)),
            StreamMode::Realtime,
        );
        let mut wanted = family_requests(16);
        let keep: Vec<BuildRequest> = wanted[..4].to_vec();
        producer.set_wanted(1, &mut wanted);
        assert_eq!(producer.stats().queued, 16);
        // Twelve requests leave the wanted set before any job could start.
        let mut wanted = keep.clone();
        producer.set_wanted(2, &mut wanted);
        assert_eq!(producer.stats().cancelled, 12);
        assert_eq!(producer.stats().queued, 4);
        blocker.wait().expect("the blocker ran");
        let out = wait_for(&mut producer, 4);
        assert_eq!(out.len(), 4);
        let mut built: Vec<LodKey> = out
            .iter()
            .map(|r| r.items[0].0.parent().expect("a family child"))
            .collect();
        built.sort();
        let mut expected: Vec<LodKey> = keep.iter().map(|r| r.kind.key()).collect();
        expected.sort();
        assert_eq!(built, expected, "only the wanted families ran");
        // Four families of four built children each: nothing of the cancelled ones ran.
        assert_eq!(backend.calls(), 16);
        std::thread::sleep(Duration::from_millis(20));
        let mut more = Vec::new();
        producer.poll(&mut more, usize::MAX);
        assert!(more.is_empty());
        producer.shutdown();
        jobs.shutdown();
    }

    /// A source whose columns take time and that counts the columns filled after a cancel.
    struct SlowColumns {
        inner: ShapedCube,
        after_cancel: std::sync::atomic::AtomicU32,
        column: Duration,
    }

    impl cp_voxel::BaseSource for SlowColumns {
        fn identity(&self) -> &cp_voxel::GeneratorIdentity {
            self.inner.identity()
        }
        fn fill(
            &self,
            level: u8,
            region: cp_core::math::IAabb,
            out: &mut [cp_core::ids::BlockStateId],
            cancel: &dyn Fn() -> bool,
        ) -> Result<(), cp_voxel::Cancelled> {
            let slow = || {
                std::thread::sleep(self.column);
                false
            };
            // The inner source polls once per column; every poll here also waits a column's
            // time, and a poll that sees the cancel counts the column it just finished.
            let polled = || {
                let stop = cancel();
                if stop {
                    self.after_cancel.fetch_add(1, Ordering::AcqRel);
                }
                stop || slow()
            };
            self.inner.fill(level, region, out, &polled)
        }
        fn classify(&self, key: LodKey) -> NodeClass {
            self.inner.classify(key)
        }
        fn subtree_empty(&self, key: LodKey) -> bool {
            self.inner.subtree_empty(key)
        }
        fn shape(&self) -> Option<cp_voxel::SourceShape> {
            self.inner.shape()
        }
    }

    #[test]
    fn taken_jobs_stop_within_one_column() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "column-test");
        let source = Arc::new(SlowColumns {
            inner: ShapedCube::new(IVec3::new(0, -8, 0), 1000),
            after_cancel: std::sync::atomic::AtomicU32::new(0),
            column: Duration::from_micros(500),
        });
        let world = cp_voxel::VoxelWorld::new(
            Arc::clone(&source) as Arc<dyn cp_voxel::BaseSource>,
            voxel_tables(),
            cp_voxel::WorldConfig::for_root_level(6),
        );
        let snapshot = Arc::new(world.snapshot());
        let (mut producer, backend) = producer(
            &jobs,
            SlowBackend::new(Duration::ZERO),
            StreamMode::Realtime,
        );
        // A family fill of 68 × 68 columns takes about 2.3 s here.
        let mut wanted = vec![request(
            GRID,
            BuildKind::Family {
                parent: LodKey::new(2, IVec3::new(0, 7, 0)),
            },
            &snapshot,
        )];
        producer.set_wanted(1, &mut wanted);
        let start = Instant::now();
        while producer.stats().running == 0 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(producer.stats().running, 1, "the job started");
        std::thread::sleep(Duration::from_millis(30));
        let cancelled_at = Instant::now();
        producer.set_wanted(2, &mut Vec::new());
        while producer.stats().running > 0 && cancelled_at.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_micros(100));
        }
        let stopped_after = cancelled_at.elapsed();
        assert_eq!(producer.stats().running, 0);
        assert_eq!(
            source.after_cancel.load(Ordering::Acquire),
            1,
            "the fill stopped at its next column poll"
        );
        assert_eq!(backend.calls(), 0, "nothing was meshed");
        let mut out = Vec::new();
        producer.poll(&mut out, usize::MAX);
        assert!(out.is_empty(), "a stopped job sends nothing");
        assert_eq!(producer.stats().cancelled, 1);
        println!(
            "a taken family job stopped {stopped_after:?} after its cancel (columns of 0.5 ms)"
        );
        assert!(
            stopped_after < Duration::from_millis(250),
            "{stopped_after:?}"
        );
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn the_class_cache_answers_known_void_requests() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "class-test");
        let (mut producer, backend) =
            producer(&jobs, RecordingBackend::default(), StreamMode::Realtime);
        let snapshot = Arc::new(loose_world().snapshot());
        // A chunk of air inside the loose hull (not quick-void): Empty only by its job.
        let air = LodKey::new(0, IVec3::new(0, 31, 0));
        assert_eq!(snapshot.quick_class(air), None);
        assert!(!snapshot.quick_subtree_empty(air));
        let mut wanted = vec![request(GRID, BuildKind::Single { key: air }, &snapshot)];
        producer.set_wanted(1, &mut wanted);
        let out = wait_for(&mut producer, 1);
        assert!(matches!(
            out[0].items[0].2,
            BuildOutcome::Void {
                class: NodeClass::Empty,
                ..
            }
        ));
        assert_eq!(out[0].source, BuildSource::Job);
        // Wanted again later: answered without a job.
        let mut wanted = vec![request(GRID, BuildKind::Single { key: air }, &snapshot)];
        producer.set_wanted(3, &mut wanted);
        let mut out = Vec::new();
        producer.poll(&mut out, usize::MAX);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].source, BuildSource::Cache);
        // At another revision the cache knows nothing.
        let mut other = request(GRID, BuildKind::Single { key: air }, &snapshot);
        other.revisions[0] = 5;
        producer.set_wanted(4, &mut vec![other]);
        let out = wait_for(&mut producer, 1);
        assert_eq!(out[0].source, BuildSource::Job);
        // An invalidated chunk is built again.
        producer.invalidate(ChunkKey::new(GRID, air));
        producer.set_wanted(
            5,
            &mut vec![request(GRID, BuildKind::Single { key: air }, &snapshot)],
        );
        let out = wait_for(&mut producer, 1);
        assert_eq!(out[0].source, BuildSource::Job);
        assert!(backend.prepared().is_empty());
        let stats = producer.stats();
        assert_eq!(stats.completed, 3, "the cache answer is not a build");
        assert_eq!(stats.void_job, 3);
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn families_of_quick_void_children_need_no_job() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "quick-test");
        let (mut producer, backend) =
            producer(&jobs, RecordingBackend::default(), StreamMode::Realtime);
        let snapshot = Arc::new(shaped_world().snapshot());
        // Far above the cube: every child is quick-Empty.
        let parent = LodKey::new(3, IVec3::new(0, 20, 0));
        let mut wanted = vec![request(GRID, BuildKind::Family { parent }, &snapshot)];
        producer.set_wanted(1, &mut wanted);
        assert_eq!(producer.stats().queued, 0, "no job");
        let mut out = Vec::new();
        producer.poll(&mut out, usize::MAX);
        assert_eq!(out.len(), 1);
        assert!(out[0].items.is_empty());
        assert_eq!(out[0].source, BuildSource::Cache);
        // A family across the surface is built, its air children left out.
        let mut wanted = vec![request(
            GRID,
            BuildKind::Family {
                parent: surface_parent(),
            },
            &snapshot,
        )];
        producer.set_wanted(2, &mut wanted);
        let out = wait_for(&mut producer, 1);
        assert_eq!(out[0].items.len(), 4);
        assert_eq!(backend.prepared().len(), 4);
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn running_jobs_wanted_again_are_revived() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "revive-test");
        let (mut producer, backend) = producer(
            &jobs,
            SlowBackend::new(Duration::from_millis(60)),
            StreamMode::Realtime,
        );
        let mut wanted = family_requests(1);
        let again = wanted.clone();
        producer.set_wanted(1, &mut wanted);
        let start = Instant::now();
        while backend.calls() == 0 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
        // Out for one frame, wanted again in the next: the meshing job keeps going.
        producer.set_wanted(2, &mut Vec::new());
        producer.set_wanted(3, &mut again.clone());
        let out = wait_for(&mut producer, 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].items.len(), 4);
        assert_eq!(backend.calls(), 4, "built once");
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn the_memory_cache_behind_the_seam() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(1, 1), "mem-test");
        let backend = Arc::new(RecordingBackend::default());
        let config = StreamConfig {
            mem_cache_bytes: 200,
            ..StreamConfig::default()
        };
        let mut producer =
            Producer::new(&config, jobs.spawner(), backend, stream_tables()).expect("a producer");
        let key = |x| ChunkKey::new(GRID, LodKey::new(2, IVec3::new(x, 0, 0)));
        let entry = |revision, tag| CachedMesh {
            revision,
            class: NodeClass::Mixed,
            mesh: tests_support::Recorded(tag),
            summary: MeshSummary::default(),
            bytes: 64,
        };
        for x in 0..3 {
            producer.keep(key(x), entry(1, x as usize));
        }
        assert_eq!(producer.cached(key(0), 1).map(|e| e.mesh.0), Some(0));
        assert!(producer.cached(key(0), 2).is_none(), "revision miss");
        // 64 bytes over the budget: the least recently used (1) goes.
        producer.keep(key(3), entry(1, 3));
        assert!(producer.cached(key(1), 1).is_none());
        assert!(producer.cached(key(0), 1).is_some());
        producer.invalidate(key(0));
        assert!(producer.cached(key(0), 1).is_none());
        assert_eq!(producer.stats().mem_hits, 2);
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn a_deterministic_poll_receives_the_result_of_a_due_job_a_pump_finished() {
        // A pump runs a due job and is preempted between sending its result and marking the
        // job finished (40 ms here). The blocking poll that sees the job no longer taken must
        // find its result: the state changes only after the send, so the frame thread cannot
        // stop waiting before the result is in the channel (§7.12: applied exactly at n + 4).
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "deterministic-race");
        let (mut producer, _) = producer(
            &jobs,
            SlowBackend::new(Duration::from_millis(2)),
            StreamMode::Deterministic { latency_frames: 1 },
        );
        producer
            .shared
            .finish_delay_ms
            .store(40, std::sync::atomic::Ordering::Release);
        let mut wanted = family_requests(1);
        producer.set_wanted(1, &mut wanted);
        let job = Arc::clone(&producer.tracked.values().next().expect("a job").job);
        // A pump takes it (the frame thread would otherwise run it itself, which has no race).
        let start = Instant::now();
        while job.state() == JobState::Pending && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_ne!(job.state(), JobState::Pending, "no pump took the job");
        // The poll of frame 2: published at frame 1 with a latency of 1, the job is due.
        let mut out = Vec::new();
        producer.poll(&mut out, usize::MAX);
        assert_eq!(out.len(), 1, "the due result missed its frame");
        assert_eq!(job.state(), JobState::Delivered);
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn realtime_polls_hand_out_edit_group_results_first() {
        // An edit group's result must not wait behind up to 256 undrained streaming results
        // (I11: shown at most 2 frames after the receipt).
        let jobs = JobSystem::with_policy(WorkerPolicy::new(1, 1), "group-first");
        let (mut producer, _) = producer(&jobs, RecordingBackend::default(), StreamMode::Realtime);
        let finished = |x: i32, group: Option<u64>| Finished {
            key: DeliveryKey {
                publish_frame: 1,
                grid: GRID,
                key: LodKey::new(2, IVec3::new(x, 0, 0)),
                rank: if group.is_some() { 0 } else { 2 },
                seq: x as u64,
            },
            job: None,
            result: BuildResult {
                grid: GRID,
                group,
                items: vec![(
                    LodKey::new(2, IVec3::new(x, 0, 0)),
                    0,
                    BuildOutcome::Void {
                        class: NodeClass::Empty,
                        subtree_empty: true,
                    },
                )],
                ms: BuildMs::default(),
                source: BuildSource::Job,
            },
            origins: vec![Origin::Built],
        };
        for x in 0..40 {
            producer.stash.push_back(finished(x, None));
        }
        producer.stash.push_back(finished(40, Some(7)));
        producer.stash_groups += 1;
        let mut out = Vec::new();
        producer.poll(&mut out, 16);
        assert_eq!(out.len(), 16);
        assert_eq!(out[0].group, Some(7), "the group result goes first");
        // The streaming results follow in the order they finished.
        let order: Vec<i32> = out[1..].iter().map(|r| r.items[0].0.pos.x).collect();
        assert_eq!(order, (0..15).collect::<Vec<i32>>());
        assert_eq!(producer.stash.len(), 25);
        assert_eq!(producer.stats().groups, 0);
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn forgetting_a_grid_drops_its_caches_requests_and_results() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(2, 2), "forget-test");
        let (mut producer, _) = producer(
            &jobs,
            SlowBackend::new(Duration::from_millis(1)),
            StreamMode::Realtime,
        );
        let other = GridId::Body(BodyId(5));
        let key = |grid, x| ChunkKey::new(grid, LodKey::new(2, IVec3::new(x, 0, 0)));
        let entry = |tag| CachedMesh {
            revision: 0,
            class: NodeClass::Opaque,
            mesh: tag,
            summary: MeshSummary::default(),
            bytes: 64,
        };
        producer.keep(key(GRID, 0), entry(1));
        producer.keep(key(other, 0), entry(2));
        producer.classes.put(
            key(GRID, 1),
            ClassEntry {
                revision: 0,
                class: NodeClass::Empty,
                subtree_empty: true,
                summary: None,
            },
        );
        // Requests of both grids, some of them still running when the grid is forgotten.
        let mut wanted = family_requests(8);
        for request in &mut wanted[4..] {
            request.grid = other;
        }
        producer.set_wanted(1, &mut wanted);
        producer.forget_grid(GRID);
        assert!(
            producer.cached(key(GRID, 0), 0).is_none(),
            "the memory cache forgot it"
        );
        assert_eq!(producer.cached(key(other, 0), 0).map(|e| e.mesh), Some(2));
        assert!(
            producer.classes.void(key(GRID, 1), 0).is_none(),
            "the class cache forgot it"
        );
        let start = Instant::now();
        let mut out = Vec::new();
        while start.elapsed() < Duration::from_secs(20) {
            producer.poll(&mut out, usize::MAX);
            let stats = producer.stats();
            if stats.queued == 0 && stats.running == 0 && out.len() >= 4 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(20));
        producer.poll(&mut out, usize::MAX);
        assert_eq!(out.len(), 4, "only the other grid's results");
        assert!(out.iter().all(|r| r.grid == other));
        producer.shutdown();
        jobs.shutdown();
    }
}
