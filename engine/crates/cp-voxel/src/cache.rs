//! Bounded single-flight cache of generated base chunks (contract §5.1, "Snapshots").
//!
//! The first request for a missing chunk generates it ("leader"); concurrent requests for the
//! same chunk wait for that one generation instead of starting their own. Ready chunks are
//! kept until the byte budget forces the least recently used ones out. The cache memoises a
//! pure function of the key (the base world never changes), so its state affects speed only,
//! never results.
//!
//! Pins (STREAMING.md §3.2, [`crate::BasePin`]) keep a ready chunk from eviction: the LRU skips
//! pinned entries, so only pinned bytes may exceed the budget. Every lookup is counted, in the
//! cache ([`CacheUsage::hits`], [`CacheUsage::misses`]) and in the calling thread's
//! [`crate::ReadStats`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cp_core::coords::LodKey;
use parking_lot::{Condvar, Mutex};
use rustc_hash::FxHashMap;

use crate::base::Cancelled;
use crate::chunk::VoxelChunk;
use crate::residency::{ReadKind, record_read};

/// How often a waiting request re-checks its own cancel callback.
const CANCEL_POLL: Duration = Duration::from_millis(2);

/// The outcome of one generation, shared by its leader and its waiters.
struct Flight {
    state: Mutex<FlightState>,
    done: Condvar,
}

enum FlightState {
    Running,
    Done(Arc<VoxelChunk>),
    /// The leader was cancelled or panicked; waiters retry.
    Failed,
}

enum Entry {
    Ready {
        chunk: Arc<VoxelChunk>,
        bytes: usize,
        /// Key of the entry in `Inner::lru` while it is unpinned; unused while pinned.
        stamp: u64,
        /// Live pins; a pinned entry is not in `Inner::lru` and is never evicted.
        pins: u32,
    },
    Pending(Arc<Flight>),
}

#[derive(Default)]
struct Inner {
    entries: FxHashMap<LodKey, Entry>,
    /// Unpinned ready entries by last use, oldest first.
    lru: BTreeMap<u64, LodKey>,
    clock: u64,
    /// Bytes of all ready entries, pinned ones included.
    bytes: usize,
    pinned_chunks: usize,
    pinned_bytes: usize,
    hits: u64,
    misses: u64,
}

impl Inner {
    /// Evicts the least recently used unpinned entries until the ready bytes fit `budget` or
    /// only pinned entries are left.
    fn evict(&mut self, budget: usize) {
        while self.bytes > budget {
            let Some((_, oldest)) = self.lru.pop_first() else {
                break;
            };
            if let Some(Entry::Ready { bytes, .. }) = self.entries.remove(&oldest) {
                self.bytes -= bytes;
            }
        }
    }
}

/// Size of the base-chunk cache of a [`crate::VoxelWorld`] and its snapshots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheUsage {
    /// Chunks kept, pinned ones included.
    pub chunks: usize,
    /// Bytes they occupy ([`VoxelChunk::memory_bytes`]).
    pub bytes: usize,
    /// The budget in bytes. `bytes` exceeds it only while pinned chunks alone do.
    pub budget: usize,
    /// Lookups answered by a ready chunk, since the cache was made (all threads).
    pub hits: u64,
    /// Lookups that found no ready chunk and generated it or waited for another thread's
    /// generation. A lookup that retries after a failed generation counts again.
    pub misses: u64,
    /// Chunks held by at least one [`crate::BasePin`]; they are never evicted.
    pub pinned_chunks: usize,
    /// Bytes of the pinned chunks.
    pub pinned_bytes: usize,
}

/// Single-flight, byte-bounded cache of base chunks, shared by a world and its snapshots.
pub(crate) struct BaseCache {
    inner: Mutex<Inner>,
    budget: usize,
}

/// Removes a pending entry and wakes its waiters unless the generation finished; counts the
/// generation in the leader thread's read statistics either way.
struct LeaderGuard<'a> {
    cache: &'a BaseCache,
    key: LodKey,
    flight: Arc<Flight>,
    started: Instant,
    finished: bool,
}

impl LeaderGuard<'_> {
    fn finish(mut self, chunk: Arc<VoxelChunk>) {
        let bytes = chunk.memory_bytes();
        {
            let mut inner = self.cache.inner.lock();
            inner.clock += 1;
            let stamp = inner.clock;
            inner.lru.insert(stamp, self.key);
            inner.bytes += bytes;
            inner.entries.insert(
                self.key,
                Entry::Ready {
                    chunk: Arc::clone(&chunk),
                    bytes,
                    stamp,
                    pins: 0,
                },
            );
            inner.evict(self.cache.budget);
        }
        *self.flight.state.lock() = FlightState::Done(chunk);
        self.flight.done.notify_all();
        self.finished = true;
    }
}

impl Drop for LeaderGuard<'_> {
    fn drop(&mut self) {
        // A cancelled or panicked generation blocked the thread as well.
        record_read(ReadKind::Generated, self.started.elapsed());
        if self.finished {
            return;
        }
        {
            let mut inner = self.cache.inner.lock();
            let ours = matches!(
                inner.entries.get(&self.key),
                Some(Entry::Pending(flight)) if Arc::ptr_eq(flight, &self.flight)
            );
            if ours {
                inner.entries.remove(&self.key);
            }
        }
        *self.flight.state.lock() = FlightState::Failed;
        self.flight.done.notify_all();
    }
}

enum Role {
    Leader(Arc<Flight>),
    Waiter(Arc<Flight>),
}

impl BaseCache {
    /// An empty cache that keeps at most `budget` bytes of unpinned ready chunks.
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            budget,
        }
    }

    /// The cached chunk for `key`, or the result of `generate` (called at most once per
    /// missing key at a time, across all threads).
    ///
    /// A waiting request returns [`Cancelled`] when its own `cancel` fires; when the leader is
    /// cancelled or panics, waiters retry and one of them generates.
    pub(crate) fn get_or_generate(
        &self,
        key: LodKey,
        cancel: &dyn Fn() -> bool,
        generate: impl Fn() -> Result<VoxelChunk, Cancelled>,
    ) -> Result<Arc<VoxelChunk>, Cancelled> {
        loop {
            let role = {
                let mut inner = self.inner.lock();
                let inner = &mut *inner;
                match inner.entries.get_mut(&key) {
                    Some(Entry::Ready {
                        chunk, stamp, pins, ..
                    }) => {
                        if *pins == 0 {
                            inner.clock += 1;
                            inner.lru.remove(stamp);
                            *stamp = inner.clock;
                            inner.lru.insert(inner.clock, key);
                        }
                        inner.hits += 1;
                        record_read(ReadKind::Hit, Duration::ZERO);
                        return Ok(Arc::clone(chunk));
                    }
                    Some(Entry::Pending(flight)) => {
                        inner.misses += 1;
                        Role::Waiter(Arc::clone(flight))
                    }
                    None => {
                        inner.misses += 1;
                        let flight = Arc::new(Flight {
                            state: Mutex::new(FlightState::Running),
                            done: Condvar::new(),
                        });
                        inner
                            .entries
                            .insert(key, Entry::Pending(Arc::clone(&flight)));
                        Role::Leader(flight)
                    }
                }
            };
            match role {
                Role::Leader(flight) => {
                    let guard = LeaderGuard {
                        cache: self,
                        key,
                        flight,
                        started: Instant::now(),
                        finished: false,
                    };
                    // On `Err` or a panic the guard wakes the waiters, which then retry.
                    let chunk = Arc::new(generate()?);
                    guard.finish(Arc::clone(&chunk));
                    return Ok(chunk);
                }
                Role::Waiter(flight) => {
                    let started = Instant::now();
                    let outcome = {
                        let mut state = flight.state.lock();
                        loop {
                            match &*state {
                                FlightState::Done(chunk) => break Some(Ok(Arc::clone(chunk))),
                                FlightState::Failed => break None,
                                FlightState::Running => {
                                    if cancel() {
                                        break Some(Err(Cancelled));
                                    }
                                    flight.done.wait_for(&mut state, CANCEL_POLL);
                                }
                            }
                        }
                    };
                    record_read(ReadKind::Waited, started.elapsed());
                    if let Some(result) = outcome {
                        return result;
                    }
                }
            }
        }
    }

    /// Pins the ready entry of `key` and returns its chunk. `chunk` is what a lookup of `key`
    /// just returned: if the entry was evicted since, it goes back in, pinned. `None` when a
    /// new generation of `key` is pending; the caller looks the key up again and retries.
    pub(crate) fn pin(&self, key: LodKey, chunk: Arc<VoxelChunk>) -> Option<Arc<VoxelChunk>> {
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        match inner.entries.get_mut(&key) {
            Some(Entry::Ready {
                chunk: cached,
                bytes,
                stamp,
                pins,
            }) => {
                if *pins == 0 {
                    inner.lru.remove(stamp);
                    inner.pinned_chunks += 1;
                    inner.pinned_bytes += *bytes;
                }
                *pins = pins
                    .checked_add(1)
                    .expect("fewer than 2^32 pins of one chunk");
                Some(Arc::clone(cached))
            }
            Some(Entry::Pending(_)) => None,
            None => {
                let bytes = chunk.memory_bytes();
                inner.bytes += bytes;
                inner.pinned_chunks += 1;
                inner.pinned_bytes += bytes;
                inner.entries.insert(
                    key,
                    Entry::Ready {
                        chunk: Arc::clone(&chunk),
                        bytes,
                        stamp: 0,
                        pins: 1,
                    },
                );
                inner.evict(self.budget);
                Some(chunk)
            }
        }
    }

    /// Releases one pin of `key`. The last one makes the entry the most recently used
    /// unpinned one, and the budget applies to it again at once.
    pub(crate) fn unpin(&self, key: LodKey) {
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        let entry = inner.entries.get_mut(&key);
        // A pin always holds a pinned entry, and nothing evicts those.
        debug_assert!(
            matches!(entry.as_deref(), Some(Entry::Ready { pins, .. }) if *pins > 0),
            "unpin of {key:?}, which is not pinned"
        );
        let Some(Entry::Ready {
            bytes, stamp, pins, ..
        }) = entry
        else {
            return;
        };
        if *pins == 0 {
            return;
        }
        *pins -= 1;
        if *pins > 0 {
            return;
        }
        inner.clock += 1;
        *stamp = inner.clock;
        let bytes = *bytes;
        inner.pinned_chunks -= 1;
        inner.pinned_bytes -= bytes;
        inner.lru.insert(inner.clock, key);
        inner.evict(self.budget);
    }

    /// Current size of the cache.
    pub(crate) fn usage(&self) -> CacheUsage {
        let inner = self.inner.lock();
        CacheUsage {
            chunks: inner.lru.len() + inner.pinned_chunks,
            bytes: inner.bytes,
            budget: self.budget,
            hits: inner.hits,
            misses: inner.misses,
            pinned_chunks: inner.pinned_chunks,
            pinned_bytes: inner.pinned_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cp_core::ids::BlockStateId;
    use cp_core::math::IVec3;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn key(x: i32) -> LodKey {
        LodKey::lod0(IVec3::new(x, 0, 0))
    }

    impl BaseCache {
        /// Checks the bookkeeping: the LRU holds exactly the unpinned ready entries, and the
        /// byte and pin totals are the sums over the entries.
        fn check(&self) {
            let inner = self.inner.lock();
            let (mut bytes, mut pinned_chunks, mut pinned_bytes) = (0, 0, 0);
            let mut unpinned = 0;
            for (key, entry) in &inner.entries {
                let Entry::Ready {
                    bytes: size,
                    stamp,
                    pins,
                    ..
                } = entry
                else {
                    continue;
                };
                bytes += size;
                if *pins > 0 {
                    pinned_chunks += 1;
                    pinned_bytes += size;
                } else {
                    unpinned += 1;
                    assert_eq!(inner.lru.get(stamp), Some(key), "{key:?} in the LRU");
                }
            }
            assert_eq!(inner.lru.len(), unpinned);
            assert_eq!(inner.bytes, bytes);
            assert_eq!(inner.pinned_chunks, pinned_chunks);
            assert_eq!(inner.pinned_bytes, pinned_bytes);
            assert!(inner.bytes <= self.budget || inner.lru.is_empty());
        }
    }

    #[test]
    fn hits_do_not_generate_and_the_budget_evicts_lru() {
        let per_chunk = VoxelChunk::uniform(BlockStateId(1)).memory_bytes();
        let cache = BaseCache::new(per_chunk * 2);
        let calls = AtomicUsize::new(0);
        let generate = || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(VoxelChunk::uniform(BlockStateId(1)))
        };
        let never = || false;
        let first = cache.get_or_generate(key(0), &never, generate).unwrap();
        let again = cache.get_or_generate(key(0), &never, generate).unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        cache.get_or_generate(key(1), &never, generate).unwrap();
        // Touch 0 so that 1 is the least recently used one.
        cache.get_or_generate(key(0), &never, generate).unwrap();
        cache.get_or_generate(key(2), &never, generate).unwrap();
        let usage = cache.usage();
        assert_eq!(usage.chunks, 2);
        assert_eq!(usage.bytes, per_chunk * 2);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        cache.get_or_generate(key(0), &never, generate).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 3, "0 survived");
        cache.get_or_generate(key(1), &never, generate).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 4, "1 was evicted");
    }

    #[test]
    fn cancelled_and_panicking_leaders_leave_no_pending_entry() {
        let cache = BaseCache::new(1 << 20);
        let never = || false;
        let result = cache.get_or_generate(key(0), &never, || Err(Cancelled));
        assert_eq!(result.unwrap_err(), Cancelled);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            cache.get_or_generate(key(0), &never, || panic!("generator bug"))
        }));
        assert!(panicked.is_err());
        let chunk = cache
            .get_or_generate(key(0), &never, || Ok(VoxelChunk::uniform(BlockStateId(2))))
            .unwrap();
        assert_eq!(chunk.get(0), BlockStateId(2));
    }

    #[test]
    fn pinned_entries_skip_the_lru_and_count_separately() {
        let per_chunk = VoxelChunk::uniform(BlockStateId(1)).memory_bytes();
        let cache = BaseCache::new(per_chunk * 2);
        let calls = AtomicUsize::new(0);
        let generate = || {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(VoxelChunk::uniform(BlockStateId(1)))
        };
        let never = || false;
        // Pin 0 twice (nested), then push 1..6 through the two-chunk budget.
        let zero = cache.get_or_generate(key(0), &never, generate).unwrap();
        let pinned = cache.pin(key(0), Arc::clone(&zero)).expect("ready");
        assert!(Arc::ptr_eq(&pinned, &zero));
        cache.pin(key(0), zero).expect("ready");
        cache.check();
        for x in 1..6 {
            cache.get_or_generate(key(x), &never, generate).unwrap();
            cache.check();
        }
        let usage = cache.usage();
        assert_eq!((usage.chunks, usage.pinned_chunks), (2, 1));
        assert_eq!(
            (usage.bytes, usage.pinned_bytes),
            (2 * per_chunk, per_chunk)
        );
        cache.get_or_generate(key(0), &never, generate).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            6,
            "the pinned chunk survived"
        );
        // One pin left: still pinned.
        cache.unpin(key(0));
        cache.check();
        assert_eq!(cache.usage().pinned_chunks, 1);
        // The last pin makes 0 the most recently used chunk: 5 is evicted first.
        cache.unpin(key(0));
        cache.check();
        let usage = cache.usage();
        assert_eq!(
            (usage.chunks, usage.pinned_chunks, usage.pinned_bytes),
            (2, 0, 0)
        );
        cache.get_or_generate(key(6), &never, generate).unwrap();
        cache.get_or_generate(key(0), &never, generate).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 7, "0 was kept, 5 evicted");
        cache.get_or_generate(key(5), &never, generate).unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 8);
        // Lookups: 1 + 5 + 1 + 1 + 1 + 1 = 10, of which 2 hit (key 0 twice).
        let usage = cache.usage();
        assert_eq!((usage.hits, usage.misses), (2, 8));
    }

    #[test]
    fn pins_beyond_the_budget_evict_everything_else() {
        let per_chunk = VoxelChunk::uniform(BlockStateId(1)).memory_bytes();
        let cache = BaseCache::new(per_chunk * 2);
        let never = || false;
        let generate = || Ok(VoxelChunk::uniform(BlockStateId(1)));
        // An entry evicted between its lookup and its pin is put back, pinned.
        for x in 0..4 {
            let chunk = cache.get_or_generate(key(x), &never, generate).unwrap();
            assert!(cache.pin(key(x), chunk).is_some());
            cache.check();
        }
        for x in 10..14 {
            let chunk = cache.get_or_generate(key(x), &never, generate).unwrap();
            drop(chunk);
            cache.check();
        }
        let usage = cache.usage();
        assert_eq!((usage.chunks, usage.pinned_chunks), (4, 4));
        assert_eq!(usage.bytes, 4 * per_chunk);
        // A chunk evicted before it was pinned comes back as a pinned entry.
        let late = cache.get_or_generate(key(20), &never, generate).unwrap();
        assert_eq!(cache.usage().chunks, 4, "20 was evicted at once");
        assert!(Arc::ptr_eq(
            &cache.pin(key(20), Arc::clone(&late)).expect("put back"),
            &late
        ));
        cache.check();
        assert_eq!(cache.usage().pinned_chunks, 5);
        // Releasing every pin brings the cache back within the budget.
        for x in [0, 1, 2, 3, 20] {
            cache.unpin(key(x));
            cache.check();
        }
        let usage = cache.usage();
        assert_eq!((usage.chunks, usage.pinned_chunks), (2, 0));
    }
}
