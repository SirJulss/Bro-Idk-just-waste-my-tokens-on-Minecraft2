//! The housekeeping thread (STREAMING.md §7.1, §7.7): disk writes and deferred drops.
//!
//! One dedicated thread owned by the producer, not a cp-jobs Background job: cp-jobs never
//! starts a Background job while Streaming work is queued under the shared bulk limit
//! (`cp-jobs/src/queue.rs:19-31, 314-328`), and streaming keeps Streaming work queued for
//! minutes. It runs two kinds of work in the order they were sent:
//!
//! - **Disk writes** from the jobs: at most [`WRITE_QUEUE_RECORDS`] (4,096) records wait at a
//!   time; a write beyond that is dropped and counted ([`WriteQueue::push`] never blocks).
//! - **Deferred drops** from the frame thread: old snapshots, freed meshes, evicted cache
//!   entries and finished or cancelled requests, so that the frame thread never frees large
//!   allocations (no drop above 64 KiB on the frame thread). Sending never blocks and never
//!   fails silently: without the thread the item is dropped in place.
//!
//! [`Housekeeping::stop`] writes what is queued, flushes the disk and joins the thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};

use crate::produce::disk_cache::{DiskCache, DiskKey};

/// Disk records that may wait for the housekeeping thread at once (STREAMING.md §7.7).
pub(crate) const WRITE_QUEUE_RECORDS: usize = 4096;

/// Writes between two reports of damaged packs.
const DAMAGE_REPORT_EVERY: u64 = 256;

/// Work for the housekeeping thread.
enum Message {
    /// Store a disk record.
    Write { key: Box<DiskKey>, value: Vec<u8> },
    /// Drop the item here.
    Drop(Box<dyn Send>),
    /// Block until the sender of the pair is dropped (tests stall the thread with it).
    #[cfg(test)]
    Pause(Receiver<()>),
    /// Finish: what was sent before is done first.
    Stop,
}

/// Counters shared by the thread and its senders.
#[derive(Debug, Default)]
struct Counters {
    /// Writes queued and not yet done.
    queued_writes: AtomicUsize,
    /// Writes done (put into the store).
    written: AtomicU64,
    /// Writes dropped because the queue was full or the thread was gone.
    dropped: AtomicU64,
    /// Items dropped on the thread.
    drops: AtomicU64,
}

/// Where the jobs send disk records. Cloned into every job context.
#[derive(Clone)]
pub(crate) struct WriteQueue {
    sender: Sender<Message>,
    counters: Arc<Counters>,
    capacity: usize,
}

impl WriteQueue {
    /// Queues a record for the disk; drops and counts it when [`WRITE_QUEUE_RECORDS`] records
    /// wait already. Never blocks.
    pub fn push(&self, key: DiskKey, value: Vec<u8>) {
        let queued = self.counters.queued_writes.fetch_add(1, Ordering::AcqRel);
        if queued >= self.capacity {
            self.counters.queued_writes.fetch_sub(1, Ordering::AcqRel);
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let message = Message::Write {
            key: Box::new(key),
            value,
        };
        if self.sender.send(message).is_err() {
            self.counters.queued_writes.fetch_sub(1, Ordering::AcqRel);
            self.counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl core::fmt::Debug for WriteQueue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WriteQueue")
            .field(
                "queued",
                &self.counters.queued_writes.load(Ordering::Relaxed),
            )
            .finish_non_exhaustive()
    }
}

/// The housekeeping thread and its queue.
pub(crate) struct Housekeeping {
    sender: Sender<Message>,
    counters: Arc<Counters>,
    capacity: usize,
    thread: Option<JoinHandle<()>>,
}

impl core::fmt::Debug for Housekeeping {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Housekeeping")
            .field("running", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

impl Housekeeping {
    /// Starts the thread; it writes records into `disk`. Without a thread (the operating
    /// system refused one) drops happen in place and writes are dropped.
    pub fn start(disk: Option<Arc<DiskCache>>) -> Self {
        Self::with_capacity(disk, WRITE_QUEUE_RECORDS)
    }

    /// [`Housekeeping::start`] with another bound of the write queue.
    pub fn with_capacity(disk: Option<Arc<DiskCache>>, capacity: usize) -> Self {
        let (sender, receiver) = crossbeam_channel::unbounded();
        let counters = Arc::new(Counters::default());
        let thread_counters = Arc::clone(&counters);
        let thread = std::thread::Builder::new()
            .name("cp-stream-housekeeping".to_owned())
            .spawn(move || run(&receiver, disk.as_deref(), &thread_counters));
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(error) => {
                log::error!(
                    "cp-stream: cannot start the housekeeping thread ({error}); drops happen on \
                     the frame thread and disk writes are dropped"
                );
                None
            }
        };
        Self {
            sender,
            counters,
            capacity,
            thread,
        }
    }

    /// The queue the jobs send disk records to.
    pub fn writer(&self) -> WriteQueue {
        WriteQueue {
            sender: self.sender.clone(),
            counters: Arc::clone(&self.counters),
            capacity: if self.thread.is_some() {
                self.capacity
            } else {
                0
            },
        }
    }

    /// Drops `item` on the housekeeping thread (in place when there is none). Never blocks.
    pub fn defer(&self, item: Box<dyn Send>) {
        if self.thread.is_none() {
            drop(item);
            return;
        }
        if let Err(crossbeam_channel::SendError(Message::Drop(item))) =
            self.sender.send(Message::Drop(item))
        {
            drop(item);
        }
    }

    /// Disk writes dropped so far (full queue, or no thread).
    pub fn dropped_writes(&self) -> u64 {
        self.counters.dropped.load(Ordering::Relaxed)
    }

    /// Disk writes done so far.
    pub fn written(&self) -> u64 {
        self.counters.written.load(Ordering::Relaxed)
    }

    /// Disk writes waiting.
    pub fn queued_writes(&self) -> usize {
        self.counters.queued_writes.load(Ordering::Relaxed)
    }

    /// Items dropped on the thread so far.
    #[cfg(test)]
    pub fn drops(&self) -> u64 {
        self.counters.drops.load(Ordering::Relaxed)
    }

    /// Stalls the thread until the returned sender is dropped (tests).
    #[cfg(test)]
    fn pause(&self) -> Sender<()> {
        let (release, wait) = crossbeam_channel::bounded(0);
        let _ = self.sender.send(Message::Pause(wait));
        release
    }

    /// Does what is queued, flushes the disk and joins the thread. Idempotent.
    pub fn stop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        let _ = self.sender.send(Message::Stop);
        if thread.join().is_err() {
            log::error!("cp-stream: the housekeeping thread panicked");
        }
    }
}

impl Drop for Housekeeping {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The thread's loop.
fn run(receiver: &Receiver<Message>, disk: Option<&DiskCache>, counters: &Counters) {
    while let Ok(message) = receiver.recv() {
        match message {
            Message::Write { key, value } => {
                if let Some(disk) = disk {
                    disk.put(&key, &value);
                }
                counters.queued_writes.fetch_sub(1, Ordering::AcqRel);
                let written = counters.written.fetch_add(1, Ordering::Relaxed) + 1;
                if written.is_multiple_of(DAMAGE_REPORT_EVERY)
                    && let Some(disk) = disk
                {
                    disk.report_damage();
                }
            }
            Message::Drop(item) => {
                drop(item);
                counters.drops.fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(test)]
            Message::Pause(wait) => {
                let _ = wait.recv();
            }
            Message::Stop => break,
        }
    }
    if let Some(disk) = disk {
        disk.report_damage();
        disk.flush();
    }
}

// The tests print what they measure (as the other crates' measurement tests do).
#[cfg(test)]
#[allow(clippy::print_stdout)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    use cp_core::coords::LodKey;
    use cp_core::math::IVec3;
    use cp_voxel::NodeClass;

    use super::*;
    use crate::DiskCacheConfig;
    use crate::produce::disk_cache::{DiskCache, encode_value, key_bytes};
    use crate::produce::tests_support::TempDir;

    /// Records the thread it is dropped on.
    struct Witness(Arc<Mutex<Option<ThreadId>>>);

    impl Drop for Witness {
        fn drop(&mut self) {
            *self.0.lock().unwrap() = Some(std::thread::current().id());
        }
    }

    #[test]
    fn deferred_drops_run_on_the_housekeeping_thread() {
        let mut house = Housekeeping::start(None);
        let seen = Arc::new(Mutex::new(None));
        house.defer(Box::new(Witness(Arc::clone(&seen))));
        house.stop();
        let thread = seen.lock().unwrap().expect("dropped");
        assert_ne!(thread, std::thread::current().id());
        assert_eq!(house.drops(), 1);
    }

    #[test]
    fn a_full_write_queue_drops_and_counts_and_never_blocks() {
        let dir = TempDir::new("house-overflow");
        let disk = Arc::new(
            DiskCache::open(&DiskCacheConfig {
                pack_bytes: 1 << 20,
                budget_bytes: 64 << 20,
                ..DiskCacheConfig::new(dir.path().to_path_buf())
            })
            .expect("opens"),
        );
        let mut house = Housekeeping::start(Some(Arc::clone(&disk)));
        let writer = house.writer();
        // Stall the thread, then push more than the queue holds.
        let release = house.pause();
        let value = encode_value(NodeClass::Mixed, &cp_mesh::ChunkMesh::new());
        let mut slowest = Duration::ZERO;
        let total = WRITE_QUEUE_RECORDS + 904;
        for i in 0..total {
            let key = key_bytes(1, 2, LodKey::new(3, IVec3::new(i as i32, 0, 0)), 3, 4);
            let start = Instant::now();
            writer.push(key, value.clone());
            slowest = slowest.max(start.elapsed());
        }
        assert_eq!(house.queued_writes(), WRITE_QUEUE_RECORDS);
        assert_eq!(house.dropped_writes(), 904);
        // Pushing never waited for the stalled thread (a generous bound for a loaded machine).
        assert!(slowest < Duration::from_millis(50), "{slowest:?}");
        drop(release);
        house.stop();
        assert_eq!(house.written(), WRITE_QUEUE_RECORDS as u64);
        assert_eq!(house.queued_writes(), 0);
        assert_eq!(disk.records(), WRITE_QUEUE_RECORDS as u64);
        println!(
            "housekeeping: {total} pushes against a stalled thread, slowest {slowest:?}, {} \
             dropped",
            house.dropped_writes()
        );
    }
}
