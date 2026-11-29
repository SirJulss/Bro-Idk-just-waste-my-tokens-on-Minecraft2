//! Requests and the published queue (STREAMING.md §7.7).
//!
//! A [`Job`] is one request as the production side tracks it. The frame thread creates it; a
//! pump token (or the frame thread itself, in the Inline and Deterministic modes) takes it with
//! a compare-and-swap `Pending → Taken` and runs it. The frame thread never cancels a cp-jobs
//! job (cancelling a queued job drops its closure on the cancelling thread,
//! `cp-jobs/src/queue.rs:180-196`); it cancels *requests*: a `Pending` job becomes `Cancelled`
//! and never runs, a `Taken` one gets its cancel flag, which the generator polls per column.
//!
//! The [`SharedQueue`] holds the published jobs. Every frame the frame thread swaps in the `K`
//! most urgent unstarted jobs ([`select_urgent`]), ordered by [`Order`] = `(band, key,
//! sequence)`; the pumps pop the most urgent one. The eight children of one parent are one
//! family job, so siblings always travel and finish together.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::time::Instant;

use cp_core::coords::LodKey;
use cp_core::ids::GridId;
use cp_voxel::NodeClass;
use parking_lot::Mutex;

use crate::seam::{BuildKind, BuildRequest};

/// Lifecycle of a [`Job`].
///
/// `Pending → Taken → Finished → Delivered` for a job that runs; `Pending → Cancelled` for one
/// that is cancelled before it starts (it never runs); `Taken → Abandoned` for one whose
/// generator stopped on its cancel flag (no result). A job answered from a cache is created
/// `Finished`. A job's result is sent before it becomes `Finished`, so it may be handed out
/// (`Taken → Delivered`) before the worker marks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub(crate) enum JobState {
    /// Waiting for a pump; may be published or not.
    Pending = 0,
    /// Taken by a pump or the frame thread and running.
    Taken = 1,
    /// Done; its result is in the result channel or the producer's stash.
    Finished = 2,
    /// Its result was handed to the frame thread.
    Delivered = 3,
    /// Cancelled before it started; it never ran and has no result.
    Cancelled = 4,
    /// Stopped by its cancel flag while running; it has no result.
    Abandoned = 5,
}

impl JobState {
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Pending,
            1 => Self::Taken,
            2 => Self::Finished,
            3 => Self::Delivered,
            4 => Self::Cancelled,
            _ => Self::Abandoned,
        }
    }
}

/// Counts of unfinished jobs, shared by the frame thread and the pumps.
///
/// A job counts in `pending` from its creation until it is taken or cancelled and in `running`
/// from just before it is taken until its result is sent. Both are momentarily too high while
/// a take races with another, never too low, so a frame that sees both at 0 has nothing left
/// in flight.
#[derive(Debug, Default)]
pub(crate) struct Load {
    /// Jobs in state `Pending`.
    pub pending: AtomicU32,
    /// Jobs in state `Taken`.
    pub running: AtomicU32,
}

/// Urgency of a request: `(band, key, sequence)`, smallest first (STREAMING.md §7.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Order {
    /// Band 0..=3 of the request.
    pub band: u8,
    /// Priority key inside the band, `⌊2^24 / (1 + p)⌋`.
    pub key: u32,
    /// Creation sequence of the job; unique, so the order is total.
    pub seq: u64,
}

/// The order in which the Inline and Deterministic modes hand results to the frame thread:
/// `(publish frame, GridId, LodKey)` of the request (STREAMING.md §7.12), then groups before
/// families before singles, then the creation sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct DeliveryKey {
    /// The frame the request was first published.
    pub publish_frame: u64,
    /// Its grid.
    pub grid: GridId,
    /// The parent of a family, the chunk of a single, the smallest member key of a group.
    pub key: LodKey,
    /// 0 edit group, 1 family, 2 single.
    pub rank: u8,
    /// Creation sequence (the group id for groups).
    pub seq: u64,
}

/// One request of the production side; see the [module documentation](self).
#[derive(Debug)]
pub(crate) struct Job {
    /// What to build (immutable; the urgency lives on the frame thread).
    pub request: BuildRequest,
    /// Creation sequence, unique per producer: the last tie-breaker of every order.
    pub seq: u64,
    /// When the frame thread created the job (for [`crate::seam::BuildMs::queued`]).
    pub created: Instant,
    /// Family: children left out of the result because their quick class is Empty or their
    /// quick subtree is empty (bit `i` = child `i`).
    pub skip: u8,
    /// Family: children known void at the request's revision from the class cache, with their
    /// `(class, subtree_empty)`; delivered without being built.
    pub known: [Option<(NodeClass, bool)>; 8],
    state: AtomicU8,
    cancel: AtomicBool,
}

impl Job {
    /// A pending job; counts itself in `load.pending`.
    pub fn pending(
        request: BuildRequest,
        seq: u64,
        skip: u8,
        known: [Option<(NodeClass, bool)>; 8],
        load: &Load,
    ) -> Self {
        load.pending.fetch_add(1, Ordering::AcqRel);
        Self {
            request,
            seq,
            created: Instant::now(),
            skip,
            known,
            state: AtomicU8::new(JobState::Pending as u8),
            cancel: AtomicBool::new(false),
        }
    }

    /// A job that a cache answered at once: created `Finished`, never counted as pending.
    pub fn answered(request: BuildRequest, seq: u64) -> Self {
        Self {
            request,
            seq,
            created: Instant::now(),
            skip: 0,
            known: [None; 8],
            state: AtomicU8::new(JobState::Finished as u8),
            cancel: AtomicBool::new(false),
        }
    }

    /// The current state.
    pub fn state(&self) -> JobState {
        JobState::from_u8(self.state.load(Ordering::Acquire))
    }

    /// Takes a pending job for running: true when this call switched it to `Taken`.
    pub fn try_take(&self, load: &Load) -> bool {
        // Counted as running first, so that `pending + running` never drops below the truth.
        load.running.fetch_add(1, Ordering::AcqRel);
        let taken = self
            .state
            .compare_exchange(
                JobState::Pending as u8,
                JobState::Taken as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok();
        if taken {
            load.pending.fetch_sub(1, Ordering::AcqRel);
        } else {
            load.running.fetch_sub(1, Ordering::AcqRel);
        }
        taken
    }

    /// Cancels a job that has not started: true when this call switched it to `Cancelled`.
    pub fn try_cancel_pending(&self, load: &Load) -> bool {
        let cancelled = self
            .state
            .compare_exchange(
                JobState::Pending as u8,
                JobState::Cancelled as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok();
        if cancelled {
            load.pending.fetch_sub(1, Ordering::AcqRel);
        }
        cancelled
    }

    /// Sets the cancel flag that a running job's generator polls.
    pub fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }

    /// Clears the cancel flag (the request is wanted again). A job that already stopped
    /// reports `Abandoned` and is replaced by a new one.
    pub fn clear_cancel(&self) {
        self.cancel.store(false, Ordering::Release);
    }

    /// True while the cancel flag is set.
    pub fn is_cancel_requested(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    /// Marks a taken job finished: called after its result was sent, so that whoever sees
    /// `Finished` (or a later state) also finds the result in the channel (a blocking
    /// Deterministic poll stops waiting for a due job once it is no longer `Taken`). A
    /// compare-and-swap from `Taken`: the frame thread may have handed the result out already
    /// and stored `Delivered`, which must stay.
    pub fn mark_finished(&self) {
        let _ = self.state.compare_exchange(
            JobState::Taken as u8,
            JobState::Finished as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// Marks a taken job abandoned (stopped by its cancel flag, no result).
    pub fn mark_abandoned(&self) {
        self.state
            .store(JobState::Abandoned as u8, Ordering::Release);
    }

    /// Marks a finished job's result as handed to the frame thread.
    pub fn mark_delivered(&self) {
        self.state
            .store(JobState::Delivered as u8, Ordering::Release);
    }

    /// The urgency of this job with the frame thread's current band and key.
    pub fn order(&self, band: u8, key: u32) -> Order {
        Order {
            band,
            key,
            seq: self.seq,
        }
    }

    /// The delivery order of this job's result.
    pub fn delivery_key(&self) -> DeliveryKey {
        let (key, rank) = match self.request.kind {
            BuildKind::Family { parent } => (parent, 1),
            BuildKind::Single { key } => (key, 2),
        };
        DeliveryKey {
            publish_frame: self.request.publish_frame,
            grid: self.request.grid,
            key,
            rank,
            seq: self.seq,
        }
    }
}

/// The published jobs the pumps take from (one `parking_lot::Mutex`).
#[derive(Debug, Default)]
pub(crate) struct SharedQueue {
    /// Published jobs, least urgent first: the pumps pop the most urgent one from the end.
    published: Mutex<Vec<Arc<Job>>>,
}

impl SharedQueue {
    /// Swaps `next` (least urgent first, see [`select_urgent`]) in as the published set, O(1)
    /// under the lock; `next` receives the previous set.
    pub fn replace(&self, next: &mut Vec<Arc<Job>>) {
        core::mem::swap(&mut *self.published.lock(), next);
    }

    /// Takes the most urgent pending job. Jobs that are no longer pending (cancelled, or taken
    /// by the frame thread) are dropped from the queue on the way.
    pub fn take(&self, load: &Load) -> Option<Arc<Job>> {
        let mut skipped = Vec::new();
        let found = {
            let mut published = self.published.lock();
            loop {
                let Some(job) = published.pop() else {
                    break None;
                };
                if job.try_take(load) {
                    break Some(job);
                }
                skipped.push(job);
            }
        };
        // Outside the lock: the last reference to a job may free its snapshot.
        drop(skipped);
        found
    }

    /// True when nothing is published.
    pub fn is_empty(&self) -> bool {
        self.published.lock().is_empty()
    }

    /// Published jobs, pending or not.
    pub fn len(&self) -> usize {
        self.published.lock().len()
    }
}

/// Selects the `k` most urgent of `candidates` (O(n) with `select_nth_unstable`, then
/// O(k log k)) and appends them to `out` least urgent first, the layout of
/// [`SharedQueue::replace`]. `candidates` is left empty.
pub(crate) fn select_urgent(
    candidates: &mut Vec<(Order, Arc<Job>)>,
    k: usize,
    out: &mut Vec<Arc<Job>>,
) {
    let k = k.max(1);
    if candidates.len() > k {
        candidates.select_nth_unstable_by(k - 1, |a, b| a.0.cmp(&b.0));
        candidates.truncate(k);
    }
    candidates.sort_unstable_by_key(|a| core::cmp::Reverse(a.0));
    out.extend(candidates.drain(..).map(|(_, job)| job));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use cp_core::ids::BodyId;
    use cp_core::math::IVec3;

    use super::*;
    use crate::produce::tests_support::{empty_snapshot, request};

    const GRID: GridId = GridId::Body(BodyId(1));

    fn job(seq: u64, load: &Load) -> Arc<Job> {
        let snapshot = empty_snapshot();
        let key = LodKey::new(2, IVec3::new(seq as i32, 0, 0));
        Arc::new(Job::pending(
            request(GRID, BuildKind::Single { key }, &snapshot),
            seq,
            0,
            [None; 8],
            load,
        ))
    }

    #[test]
    fn the_queue_hands_out_band_key_sequence_order() {
        let load = Load::default();
        // (band, key) per job, in creation order.
        let urgency = [
            (2, 5),
            (0, 9),
            (1, 0),
            (0, 9),
            (0, 3),
            (3, 0),
            (1, 0),
            (0, 3),
            (2, 4),
        ];
        let jobs: Vec<Arc<Job>> = (0..urgency.len() as u64).map(|s| job(s, &load)).collect();
        let mut candidates: Vec<(Order, Arc<Job>)> = jobs
            .iter()
            .zip(urgency)
            .map(|(j, (band, key))| (j.order(band, key), Arc::clone(j)))
            .collect();
        let mut published = Vec::new();
        select_urgent(&mut candidates, usize::MAX, &mut published);
        let queue = SharedQueue::default();
        queue.replace(&mut published);
        let mut taken = Vec::new();
        while let Some(j) = queue.take(&load) {
            taken.push(j.seq);
        }
        // (0,3): 4, 7; (0,9): 1, 3; (1,0): 2, 6; (2,4): 8; (2,5): 0; (3,0): 5.
        assert_eq!(taken, [4, 7, 1, 3, 2, 6, 8, 0, 5]);
        assert_eq!(load.pending.load(Ordering::Relaxed), 0);
        assert_eq!(load.running.load(Ordering::Relaxed), 9);
    }

    #[test]
    fn only_the_k_most_urgent_are_published() {
        let load = Load::default();
        let jobs: Vec<Arc<Job>> = (0..100).map(|s| job(s, &load)).collect();
        // Band 1 for even sequences, band 0 for odd ones; keys descending.
        let mut candidates: Vec<(Order, Arc<Job>)> = jobs
            .iter()
            .map(|j| {
                let band = if j.seq % 2 == 0 { 1 } else { 0 };
                (j.order(band, 1000 - j.seq as u32), Arc::clone(j))
            })
            .collect();
        let mut published = Vec::new();
        select_urgent(&mut candidates, 10, &mut published);
        assert!(candidates.is_empty());
        let seqs: Vec<u64> = published.iter().rev().map(|j| j.seq).collect();
        // The ten odd sequences with the smallest keys: the largest odd sequences.
        assert_eq!(seqs, [99, 97, 95, 93, 91, 89, 87, 85, 83, 81]);
    }

    #[test]
    fn cancelled_pending_jobs_are_never_taken() {
        let load = Load::default();
        let jobs: Vec<Arc<Job>> = (0..6).map(|s| job(s, &load)).collect();
        assert_eq!(load.pending.load(Ordering::Relaxed), 6);
        for j in jobs.iter().filter(|j| j.seq % 2 == 0) {
            assert!(j.try_cancel_pending(&load));
            assert_eq!(j.state(), JobState::Cancelled);
        }
        let mut published: Vec<Arc<Job>> = jobs.iter().rev().cloned().collect();
        let queue = SharedQueue::default();
        queue.replace(&mut published);
        let mut taken = Vec::new();
        while let Some(j) = queue.take(&load) {
            assert_eq!(j.state(), JobState::Taken);
            taken.push(j.seq);
        }
        assert_eq!(taken, [1, 3, 5]);
        assert!(queue.is_empty());
        // A taken job cannot be cancelled as pending, nor taken twice.
        assert!(!jobs[1].try_cancel_pending(&load));
        assert!(!jobs[1].try_take(&load));
        assert_eq!(load.pending.load(Ordering::Relaxed), 0);
        assert_eq!(load.running.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn delivery_keys_order_groups_families_singles() {
        let snapshot = empty_snapshot();
        let key = LodKey::new(3, IVec3::new(1, 2, 3));
        let load = Load::default();
        let family = Job::pending(
            request(GRID, BuildKind::Family { parent: key }, &snapshot),
            7,
            0,
            [None; 8],
            &load,
        );
        let single = Job::pending(
            request(GRID, BuildKind::Single { key }, &snapshot),
            3,
            0,
            [None; 8],
            &load,
        );
        let group = DeliveryKey {
            publish_frame: family.request.publish_frame,
            grid: GRID,
            key,
            rank: 0,
            seq: 99,
        };
        assert!(group < family.delivery_key());
        assert!(family.delivery_key() < single.delivery_key());
    }
}
