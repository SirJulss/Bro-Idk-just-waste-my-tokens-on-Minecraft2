//! Pump tokens (STREAMING.md §7.7).
//!
//! cp-jobs fixes a job's queue key when it is submitted (`cp-jobs/src/queue.rs:127-178`), so
//! the streaming priorities live in cp-stream's own queue, and cp-jobs runs *tokens*: at most
//! `T` detached jobs that drain that queue. A token carries no request in its closure (a
//! detached job can only be cancelled by the shutdown of the system,
//! `cp-jobs/src/system.rs:210-222`): it takes the most urgent published request, runs it, and
//! repeats. After [`crate::StreamConfig::pump_slice_ms`] of work it spawns its successor and
//! returns, so that a slot of the bulk limit changes hands at least that often; it also returns
//! when the queue is empty, and the frame thread spawns tokens again when work appears.
//! Tokens never wait for other jobs: under the bulk limit a bulk job that waits for a bulk job
//! keeps its slot (`cp-jobs/src/lib.rs:74-76`).
//!
//! `T = bulk_limit + 2` tokens of class Streaming with key 1 in Realtime and Deterministic mode
//! (the two extra tokens wait in the cp-jobs queue, ready for the next free slot); in Settle
//! mode the tokens are Interactive, not held back by the bulk limit, and `T = threads + 2`, so
//! that start-up uses every worker as E2's loading builds do (`cp-app/src/scene/build.rs`).

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cp_jobs::{CancelToken, JobClass, Priority};

use crate::config::StreamMode;
use crate::produce::Shared;
use crate::produce::job;
use crate::sink::MeshBackend;

/// The cp-jobs key of render tokens; the simulation pumps use key 0 and start first.
pub(crate) const TOKEN_KEY: u32 = 1;

/// Token bookkeeping, shared by the frame thread and the tokens.
#[derive(Debug)]
pub(crate) struct Pumps {
    /// Tokens alive: queued in cp-jobs or running.
    live: AtomicU32,
    /// Most tokens alive at once since the producer was made (statistics, tests).
    peak: AtomicU32,
    /// `T`, the most tokens alive at once.
    limit: AtomicU32,
    /// [`JobClass`] discriminant of new tokens.
    class: AtomicU8,
    /// Length of a slice.
    slice: Duration,
    /// Longest time from a token's start to the start of its last job, in ns: a slice ends
    /// within `slice` plus one job when this stays below `slice` (statistics, tests).
    longest_lead_ns: AtomicU64,
    /// Slices that ended by time (statistics).
    slices: AtomicU64,
}

impl Pumps {
    /// Pumps with slices of `slice_ms` and no token yet; [`Pumps::configure`] sets `T`.
    pub fn new(slice_ms: f64) -> Self {
        Self {
            live: AtomicU32::new(0),
            peak: AtomicU32::new(0),
            limit: AtomicU32::new(1),
            class: AtomicU8::new(JobClass::Streaming as u8),
            slice: Duration::from_secs_f64(slice_ms / 1e3),
            longest_lead_ns: AtomicU64::new(0),
            slices: AtomicU64::new(0),
        }
    }

    /// Sets `T` and the token class for `mode` on a job system with `bulk_limit` bulk slots and
    /// `threads` workers. Tokens above a lowered `T` retire at the end of their slice.
    pub fn configure(&self, mode: StreamMode, bulk_limit: usize, threads: usize) {
        let (limit, class) = match mode {
            StreamMode::Settle => (threads + 2, JobClass::Interactive),
            _ => (bulk_limit + 2, JobClass::Streaming),
        };
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        self.limit.store(limit, Ordering::Release);
        self.class.store(class as u8, Ordering::Release);
    }

    /// `T`.
    pub fn limit(&self) -> u32 {
        self.limit.load(Ordering::Acquire)
    }

    /// Tokens alive now.
    pub fn live(&self) -> u32 {
        self.live.load(Ordering::Acquire)
    }

    /// Most tokens alive at once so far.
    pub fn peak(&self) -> u32 {
        self.peak.load(Ordering::Acquire)
    }

    /// Longest lead of a slice (see the field) and the number of timed slices.
    pub fn slice_stats(&self) -> (Duration, u64) {
        (
            Duration::from_nanos(self.longest_lead_ns.load(Ordering::Acquire)),
            self.slices.load(Ordering::Acquire),
        )
    }

    /// Takes a token slot if fewer than `T` are alive.
    fn try_acquire(&self) -> bool {
        let limit = self.limit();
        let mut live = self.live.load(Ordering::Acquire);
        loop {
            if live >= limit {
                return false;
            }
            match self.live.compare_exchange_weak(
                live,
                live + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.peak.fetch_max(live + 1, Ordering::AcqRel);
                    return true;
                }
                Err(now) => live = now,
            }
        }
    }

    fn release(&self) {
        self.live.fetch_sub(1, Ordering::AcqRel);
    }

    fn priority(&self) -> Priority {
        let class = if self.class.load(Ordering::Acquire) == JobClass::Interactive as u8 {
            JobClass::Interactive
        } else {
            JobClass::Streaming
        };
        Priority::new(class, TOKEN_KEY)
    }

    fn note_slice(&self, lead: Duration) {
        let nanos = u64::try_from(lead.as_nanos()).unwrap_or(u64::MAX);
        self.longest_lead_ns.fetch_max(nanos, Ordering::AcqRel);
        self.slices.fetch_add(1, Ordering::AcqRel);
    }
}

/// One token slot. Dropping it releases the slot, also when cp-jobs drops the token's closure
/// without running it (after the shutdown of the system).
struct Slot<B: MeshBackend> {
    shared: Arc<Shared<B>>,
}

impl<B: MeshBackend> Drop for Slot<B> {
    fn drop(&mut self) {
        self.shared.pumps.release();
    }
}

/// Spawns tokens while fewer than `T` are alive and work is published. Frame thread.
pub(crate) fn ensure_tokens<B: MeshBackend>(shared: &Arc<Shared<B>>) {
    while !shared.is_stopping() && !shared.queue.is_empty() && shared.pumps.try_acquire() {
        spawn(Slot {
            shared: Arc::clone(shared),
        });
    }
}

/// Queues a token that owns `slot`.
fn spawn<B: MeshBackend>(slot: Slot<B>) {
    let priority = slot.shared.pumps.priority();
    let jobs = slot.shared.jobs.clone();
    jobs.spawn_detached(priority, move |cancel| run(cancel, slot));
}

/// The body of one token.
fn run<B: MeshBackend>(cancel: &CancelToken, slot: Slot<B>) {
    let shared = Arc::clone(&slot.shared);
    let start = Instant::now();
    let mut slot = Some(slot);
    loop {
        if shared.is_stopping() || cancel.is_cancelled() {
            return;
        }
        let Some(job) = shared.queue.take(&shared.load) else {
            // Release first, then look again: work published after the empty take, while this
            // token still counted as alive, would otherwise wait for the next frame.
            drop(slot.take());
            if shared.queue.is_empty() || !shared.pumps.try_acquire() {
                return;
            }
            slot = Some(Slot {
                shared: Arc::clone(&shared),
            });
            continue;
        };
        let lead = start.elapsed();
        job::execute(&shared, &job);
        drop(job);
        if start.elapsed() >= shared.pumps.slice {
            shared.pumps.note_slice(lead);
            let Some(slot) = slot.take() else {
                return;
            };
            if shared.pumps.live() > shared.pumps.limit() || shared.is_stopping() {
                // Retire: the limit was lowered (Settle ended).
                return;
            }
            spawn(slot);
            return;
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

    use cp_jobs::{JobSystem, WorkerPolicy};

    use crate::config::{StreamConfig, StreamMode};
    use crate::produce::tests_support::{SlowBackend, family_requests, stream_tables};
    use crate::produce::{Producer, Shared};
    use crate::seam::{BuildResult, Produce};

    fn producer(
        jobs: &JobSystem,
        delay: Duration,
        mode: StreamMode,
    ) -> (Producer<SlowBackend>, Arc<SlowBackend>) {
        let backend = Arc::new(SlowBackend::new(delay));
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

    fn drain<B: crate::MeshBackend>(
        producer: &mut Producer<B>,
        expected: usize,
        timeout: Duration,
    ) -> Vec<BuildResult<B::Mesh>> {
        let start = Instant::now();
        let mut out = Vec::new();
        while out.len() < expected && start.elapsed() < timeout {
            producer.poll(&mut out, usize::MAX);
            std::thread::sleep(Duration::from_millis(1));
        }
        out
    }

    fn shared<B: crate::MeshBackend>(producer: &Producer<B>) -> &Arc<Shared<B>> {
        &producer.shared
    }

    #[test]
    fn tokens_never_exceed_the_bulk_limit_plus_two_and_slices_end_in_time() {
        // Four workers, two bulk slots: T = 4. A family job of four prepares takes about
        // 0.6 ms, so a token runs several jobs per 2 ms slice.
        let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 2), "pump-test");
        let (mut producer, backend) =
            producer(&jobs, Duration::from_micros(150), StreamMode::Realtime);
        let mut wanted = family_requests(64);
        let count = wanted.len();
        producer.set_wanted(1, &mut wanted);
        let mut max_alive = 0;
        let start = Instant::now();
        let mut out = Vec::new();
        while out.len() < count && start.elapsed() < Duration::from_secs(60) {
            max_alive = max_alive.max(shared(&producer).pumps.live());
            let stats = jobs.stats();
            // Only tokens run on this system. A token that handed its slot to a successor is
            // still returning for a moment, so cp-jobs may see up to one extra job per bulk
            // slot; the slot count itself (`live`) never exceeds T.
            assert!(
                stats.queued_by_class[cp_jobs::JobClass::Streaming.index()] + stats.running
                    <= 4 + 2,
                "{stats:?}"
            );
            producer.poll(&mut out, usize::MAX);
            std::thread::sleep(Duration::from_micros(200));
        }
        assert_eq!(out.len(), count, "every family was built");
        let pumps = &shared(&producer).pumps;
        assert_eq!(pumps.limit(), 4);
        assert!(pumps.peak() <= 4, "peak {} tokens", pumps.peak());
        assert!(max_alive <= 4);
        let (lead, slices) = pumps.slice_stats();
        let slice = pumps.slice;
        // A slice ends within the slice plus one job: its last job started before the slice
        // was over (a little scheduling noise allowed), and tokens ran several jobs per slice.
        assert!(slices > 0, "no slice ended by time");
        assert!(lead > slice / 4, "the slices held one job each ({lead:?})");
        assert!(
            lead <= slice + Duration::from_millis(1),
            "a token started a job {lead:?} into its slice of {slice:?}"
        );
        assert!(backend.max_concurrent() <= 2, "the bulk limit holds");
        println!(
            "pumps: peak {} tokens (T = 4), {slices} timed slices, longest lead {lead:?} (slice \
             {slice:?}), {} prepares, at most {} at once",
            pumps.peak(),
            backend.calls(),
            backend.max_concurrent()
        );
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn settle_tokens_use_every_worker() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(4, 1), "settle-test");
        let (mut producer, backend) = producer(&jobs, Duration::from_millis(2), StreamMode::Settle);
        let mut wanted = family_requests(32);
        let count = wanted.len();
        producer.set_wanted(1, &mut wanted);
        let out = drain(&mut producer, count, Duration::from_secs(60));
        assert_eq!(out.len(), count);
        assert_eq!(shared(&producer).pumps.limit(), 6);
        // Interactive tokens are not held back by the single bulk slot.
        assert!(
            backend.max_concurrent() >= 2,
            "at most {} prepares at once",
            backend.max_concurrent()
        );
        producer.shutdown();
        jobs.shutdown();
    }

    #[test]
    fn no_token_lingers_after_the_work_is_done() {
        let jobs = JobSystem::with_policy(WorkerPolicy::new(3, 2), "linger-test");
        let (mut producer, _backend) =
            producer(&jobs, Duration::from_micros(100), StreamMode::Realtime);
        let mut wanted = family_requests(8);
        let count = wanted.len();
        producer.set_wanted(1, &mut wanted);
        let out = drain(&mut producer, count, Duration::from_secs(60));
        assert_eq!(out.len(), count);
        let start = Instant::now();
        while shared(&producer).pumps.live() > 0 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(shared(&producer).pumps.live(), 0);
        assert_eq!(shared(&producer).load.running.load(Ordering::Acquire), 0);
        producer.shutdown();
        jobs.shutdown();
    }
}
