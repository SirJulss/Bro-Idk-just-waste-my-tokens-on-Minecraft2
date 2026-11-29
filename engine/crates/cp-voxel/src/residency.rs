//! Residency of base chunks for the simulation (STREAMING.md §3.2, §7.11): pins that keep
//! cached base chunks from eviction, and per-thread counts of base-cache reads.
//!
//! Neither changes a result: the cache memoises a pure function of the key (contract §5.1),
//! so a pin only decides whether a later read generates again, and the counts only describe
//! how the calling thread's reads went.

use core::fmt;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use cp_core::coords::LodKey;

use crate::base::Cancelled;
use crate::cache::BaseCache;
use crate::chunk::VoxelChunk;
use crate::snapshot::VoxelSnapshot;

/// RAII pin: while it is alive, the cached base chunk of [`BasePin::key`] is never evicted
/// from the base-chunk cache of its world ([`crate::CacheUsage::pinned_chunks`]), so reads of
/// that chunk from any snapshot of the world never generate it again.
///
/// Pins of one key nest: the chunk is evictable again when the last one is dropped. A pin
/// keeps the cache alive (not the world) and may be dropped on any thread. Pinned chunks may
/// exceed the cache's byte budget; nothing else does.
pub struct BasePin {
    cache: Arc<BaseCache>,
    key: LodKey,
    chunk: Arc<VoxelChunk>,
}

impl BasePin {
    /// The pinned chunk's key.
    #[inline]
    #[must_use]
    pub fn key(&self) -> LodKey {
        self.key
    }

    /// The pinned base chunk: the generated cells of the key, without overrides (the chunk
    /// that [`VoxelSnapshot::sample`] returns for an unedited key).
    #[inline]
    #[must_use]
    pub fn chunk(&self) -> &Arc<VoxelChunk> {
        &self.chunk
    }
}

impl Drop for BasePin {
    fn drop(&mut self) {
        self.cache.unpin(self.key);
    }
}

impl fmt::Debug for BasePin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasePin")
            .field("key", &self.key)
            .field("bytes", &self.chunk.memory_bytes())
            .finish_non_exhaustive()
    }
}

impl VoxelSnapshot {
    /// Reads the base chunk `key` like any read (a hit, or a generation on this thread, or a
    /// wait for another thread's) and pins it in the cache shared by the world and all its
    /// snapshots until the returned pin is dropped.
    ///
    /// The base chunk is pinned whether or not `key` is edited: composite reads of edited
    /// chunks still take their `UNCHANGED` cells from it. The read counts in the calling
    /// thread's [`ReadStats`] like any other.
    ///
    /// # Errors
    /// [`Cancelled`] when `cancel` fires during the generation or the wait; nothing is pinned
    /// then.
    pub fn try_pin(&self, key: LodKey, cancel: &dyn Fn() -> bool) -> Result<BasePin, Cancelled> {
        loop {
            let chunk = self.base_chunk(key, cancel)?;
            // `None`: the chunk was evicted and is being generated again; read once more.
            if let Some(chunk) = self.cache.pin(key, chunk) {
                return Ok(BasePin {
                    cache: Arc::clone(&self.cache),
                    key,
                    chunk,
                });
            }
        }
    }
}

/// Base-cache reads of one thread (STREAMING.md §3.2, §7.11): what the reads of base chunks
/// ([`VoxelSnapshot::sample`], level-0 queries, [`VoxelSnapshot::try_pin`], …) on the
/// calling thread cost since its previous [`take_thread_read_stats`].
///
/// Every lookup of the cache counts once in the field of its role; in the rare case that a
/// generation fails (cancelled or panicked), a waiting read retries and its retry counts
/// again. Padded samples fill directly and are not cache reads. Counting per thread keeps
/// prefetch work on worker threads out of the simulation thread's numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadStats {
    /// Reads answered by a cached chunk.
    pub hits: u64,
    /// Reads that generated the chunk on this thread (including generations that were
    /// cancelled or panicked).
    pub generated: u64,
    /// Reads that waited for another thread's generation of the chunk.
    pub waited: u64,
    /// Nanoseconds this thread spent generating and waiting in those reads.
    pub blocked_ns: u64,
}

/// What one cache lookup turned out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadKind {
    Hit,
    Generated,
    Waited,
}

thread_local! {
    static THREAD_READS: Cell<ReadStats> = const {
        Cell::new(ReadStats {
            hits: 0,
            generated: 0,
            waited: 0,
            blocked_ns: 0,
        })
    };
}

/// Adds one cache lookup of the calling thread that blocked it for `blocked`.
pub(crate) fn record_read(kind: ReadKind, blocked: Duration) {
    let nanos = u64::try_from(blocked.as_nanos()).unwrap_or(u64::MAX);
    // `try_with`: a read from a thread-local destructor at thread exit is not counted.
    let _ = THREAD_READS.try_with(|reads| {
        let mut stats = reads.get();
        match kind {
            ReadKind::Hit => stats.hits += 1,
            ReadKind::Generated => stats.generated += 1,
            ReadKind::Waited => stats.waited += 1,
        }
        stats.blocked_ns = stats.blocked_ns.saturating_add(nanos);
        reads.set(stats);
    });
}

/// The base-cache reads of the calling thread since its previous call (since the thread
/// started for the first call), and resets them to zero. Covers every world the thread read.
pub fn take_thread_read_stats() -> ReadStats {
    THREAD_READS
        .try_with(|reads| reads.replace(ReadStats::default()))
        .unwrap_or_default()
}
