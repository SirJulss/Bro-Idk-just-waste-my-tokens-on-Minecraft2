//! The memory mesh cache (STREAMING.md §5.6, §7.9, §7.10) and the LRU list it shares with the
//! class cache.
//!
//! `(ChunkKey, revision) → CachedMesh`, least recently used out first by bytes
//! ([`crate::MeshBackend::bytes`]), 256 MiB by default. It is fed with every mesh that leaves
//! the sink or a node and with stale results ([`crate::seam::Produce::keep`]); a hit hands out a
//! clone and keeps the entry ([`crate::seam::Produce::cached`]). One entry per chunk: a
//! revision only grows (`cp-voxel/src/snapshot.rs:155-166`), so a newer revision replaces an
//! older one and an older one never replaces a newer one. Edits drop the chunk
//! ([`crate::seam::Produce::invalidate`]). Frame thread only; evicted and replaced meshes are
//! handed back to the caller, which drops them on the housekeeping thread.

use core::hash::Hash;

use cp_core::coords::ChunkKey;
use cp_core::ids::GridId;
use rustc_hash::FxHashMap;

use crate::seam::CachedMesh;

/// "No slot".
const NIL: u32 = u32::MAX;

/// One slot of an [`Lru`].
#[derive(Debug)]
struct Slot<K, V> {
    key: K,
    value: Option<V>,
    /// Towards the most recently used end.
    newer: u32,
    /// Towards the least recently used end.
    older: u32,
}

/// A map with an intrusive least-recently-used list: O(1) lookup, touch, insert, remove and
/// eviction. Iteration order never decides anything (contract §2.5 rule 2): the recency order
/// is the order of the calls.
#[derive(Debug)]
pub(crate) struct Lru<K, V> {
    index: FxHashMap<K, u32>,
    slots: Vec<Slot<K, V>>,
    free: Vec<u32>,
    /// Most recently used slot.
    newest: u32,
    /// Least recently used slot.
    oldest: u32,
}

impl<K: Copy + Eq + Hash, V> Default for Lru<K, V> {
    fn default() -> Self {
        Self {
            index: FxHashMap::default(),
            slots: Vec::new(),
            free: Vec::new(),
            newest: NIL,
            oldest: NIL,
        }
    }
}

impl<K: Copy + Eq + Hash, V> Lru<K, V> {
    /// Entries held.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// The entry of `key` without touching it.
    pub fn peek(&self, key: &K) -> Option<&V> {
        let &slot = self.index.get(key)?;
        self.slots[slot as usize].value.as_ref()
    }

    /// The entry of `key`, made the most recently used one.
    pub fn get(&mut self, key: &K) -> Option<&mut V> {
        let &slot = self.index.get(key)?;
        self.unlink(slot);
        self.link_newest(slot);
        self.slots[slot as usize].value.as_mut()
    }

    /// Inserts or replaces the entry of `key` as the most recently used one; returns the
    /// replaced value.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if let Some(&slot) = self.index.get(&key) {
            self.unlink(slot);
            self.link_newest(slot);
            return self.slots[slot as usize].value.replace(value);
        }
        let slot = match self.free.pop() {
            Some(slot) => {
                let s = &mut self.slots[slot as usize];
                s.key = key;
                s.value = Some(value);
                slot
            }
            None => {
                let slot = u32::try_from(self.slots.len()).expect("fewer than 2^32 cache entries");
                self.slots.push(Slot {
                    key,
                    value: Some(value),
                    newer: NIL,
                    older: NIL,
                });
                slot
            }
        };
        self.index.insert(key, slot);
        self.link_newest(slot);
        None
    }

    /// Removes the entry of `key`.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let slot = self.index.remove(key)?;
        self.unlink(slot);
        self.free.push(slot);
        self.slots[slot as usize].value.take()
    }

    /// Removes and returns the least recently used entry.
    pub fn pop_oldest(&mut self) -> Option<(K, V)> {
        if self.oldest == NIL {
            return None;
        }
        let key = self.slots[self.oldest as usize].key;
        let value = self.remove(&key)?;
        Some((key, value))
    }

    /// Removes every entry, oldest first, into `out`.
    pub fn drain_into(&mut self, out: &mut Vec<V>) {
        while let Some((_, value)) = self.pop_oldest() {
            out.push(value);
        }
    }

    /// Removes every entry whose key `select` picks, oldest first, handing each value to
    /// `out`; the others keep their order. O(entries).
    pub fn remove_where(&mut self, mut select: impl FnMut(&K) -> bool, mut out: impl FnMut(V)) {
        let mut slot = self.oldest;
        while slot != NIL {
            let next = self.slots[slot as usize].newer;
            let key = self.slots[slot as usize].key;
            if select(&key)
                && let Some(value) = self.remove(&key)
            {
                out(value);
            }
            slot = next;
        }
    }

    fn unlink(&mut self, slot: u32) {
        let (newer, older) = {
            let s = &self.slots[slot as usize];
            (s.newer, s.older)
        };
        if newer == NIL {
            self.newest = older;
        } else {
            self.slots[newer as usize].older = older;
        }
        if older == NIL {
            self.oldest = newer;
        } else {
            self.slots[older as usize].newer = newer;
        }
        let s = &mut self.slots[slot as usize];
        s.newer = NIL;
        s.older = NIL;
    }

    fn link_newest(&mut self, slot: u32) {
        let old_newest = self.newest;
        {
            let s = &mut self.slots[slot as usize];
            s.newer = NIL;
            s.older = old_newest;
        }
        if old_newest == NIL {
            self.oldest = slot;
        } else {
            self.slots[old_newest as usize].newer = slot;
        }
        self.newest = slot;
    }
}

/// The memory mesh cache; see the [module documentation](self).
#[derive(Debug)]
pub(crate) struct MemCache<M> {
    entries: Lru<ChunkKey, CachedMesh<M>>,
    /// Sum of the entries' `bytes`.
    bytes: u64,
    /// Budget in bytes.
    budget: u64,
}

impl<M: Clone> MemCache<M> {
    /// An empty cache of `budget` bytes.
    pub fn new(budget: usize) -> Self {
        Self {
            entries: Lru::default(),
            bytes: 0,
            budget: budget as u64,
        }
    }

    /// A clone of the entry of `key` at `revision`, made the most recently used one. An entry
    /// at another revision is a miss and stays.
    pub fn get(&mut self, key: ChunkKey, revision: u64) -> Option<CachedMesh<M>> {
        if self.entries.peek(&key)?.revision != revision {
            return None;
        }
        self.entries.get(&key).map(|entry| entry.clone())
    }

    /// Inserts or refreshes `entry` as the most recently used one and evicts the least
    /// recently used entries beyond the budget. Replaced and evicted meshes, and an entry that
    /// is older than the one held or larger than the whole budget, go to `dropped`.
    pub fn put(&mut self, key: ChunkKey, entry: CachedMesh<M>, dropped: &mut Vec<CachedMesh<M>>) {
        if entry.bytes > self.budget {
            dropped.push(entry);
            return;
        }
        if let Some(held) = self.entries.peek(&key)
            && held.revision > entry.revision
        {
            dropped.push(entry);
            return;
        }
        self.bytes += entry.bytes;
        if let Some(old) = self.entries.insert(key, entry) {
            self.bytes -= old.bytes;
            dropped.push(old);
        }
        while self.bytes > self.budget {
            let Some((_, old)) = self.entries.pop_oldest() else {
                break;
            };
            self.bytes -= old.bytes;
            dropped.push(old);
        }
    }

    /// Drops every revision of `key`.
    pub fn invalidate(&mut self, key: ChunkKey, dropped: &mut Vec<CachedMesh<M>>) {
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.bytes;
            dropped.push(old);
        }
    }

    /// Drops every entry of `grid` (the grid was removed; its revisions mean nothing to a grid
    /// added later under the same id).
    pub fn forget_grid(&mut self, grid: GridId, dropped: &mut Vec<CachedMesh<M>>) {
        let mut freed = 0;
        self.entries.remove_where(
            |key| key.grid == grid,
            |entry| {
                freed += entry.bytes;
                dropped.push(entry);
            },
        );
        self.bytes -= freed;
    }

    /// Removes everything (shutdown).
    pub fn clear(&mut self, dropped: &mut Vec<CachedMesh<M>>) {
        self.entries.drain_into(dropped);
        self.bytes = 0;
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Bytes held.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use cp_core::coords::{ChunkKey, LodKey};
    use cp_core::ids::{BodyId, GridId};
    use cp_core::math::IVec3;
    use cp_voxel::NodeClass;

    use super::*;
    use crate::seam::MeshSummary;

    fn key(x: i32) -> ChunkKey {
        ChunkKey::new(GridId::Body(BodyId(2)), LodKey::new(3, IVec3::new(x, 0, 0)))
    }

    fn entry(revision: u64, bytes: u64, tag: u32) -> CachedMesh<u32> {
        CachedMesh {
            revision,
            class: NodeClass::Mixed,
            mesh: tag,
            summary: MeshSummary::default(),
            bytes,
        }
    }

    #[test]
    fn the_lru_list_keeps_recency_order() {
        let mut lru: Lru<u32, u32> = Lru::default();
        for k in 0..5 {
            lru.insert(k, k * 10);
        }
        // Touch 0 and 2: the oldest are now 1, 3, 4, 0, 2.
        assert_eq!(lru.get(&0).copied(), Some(0));
        assert_eq!(lru.get(&2).copied(), Some(20));
        assert_eq!(lru.remove(&3), Some(30));
        lru.insert(9, 90);
        lru.insert(4, 41);
        let order: Vec<u32> = core::iter::from_fn(|| lru.pop_oldest().map(|(k, _)| k)).collect();
        assert_eq!(order, [1, 0, 2, 9, 4]);
        assert_eq!(lru.len(), 0);
        // Slots are reused: five were ever made.
        lru.insert(7, 70);
        assert_eq!(lru.slots.len(), 5);
        assert_eq!(lru.peek(&7), Some(&70));
    }

    #[test]
    fn the_memory_cache_evicts_by_bytes_least_recently_used_first() {
        let mut cache = MemCache::new(1000);
        let mut dropped = Vec::new();
        for x in 0..4 {
            cache.put(key(x), entry(1, 300, x as u32), &mut dropped);
        }
        // 4 × 300 > 1000: the oldest (0) went out.
        assert_eq!(dropped.iter().map(|e| e.mesh).collect::<Vec<_>>(), [0]);
        assert_eq!((cache.len(), cache.bytes()), (3, 900));
        // A hit refreshes 1, so 2 is evicted next.
        assert_eq!(cache.get(key(1), 1).map(|e| e.mesh), Some(1));
        dropped.clear();
        cache.put(key(5), entry(1, 300, 5), &mut dropped);
        assert_eq!(dropped.iter().map(|e| e.mesh).collect::<Vec<_>>(), [2]);
        assert!(cache.get(key(2), 1).is_none());
        assert!(cache.get(key(1), 1).is_some());
        // Larger than the whole budget: never held.
        dropped.clear();
        cache.put(key(6), entry(1, 2000, 6), &mut dropped);
        assert_eq!(dropped.len(), 1);
        assert!(cache.get(key(6), 1).is_none());
    }

    #[test]
    fn revisions_miss_and_only_newer_ones_replace() {
        let mut cache = MemCache::new(10_000);
        let mut dropped = Vec::new();
        cache.put(key(0), entry(4, 100, 40), &mut dropped);
        assert!(cache.get(key(0), 3).is_none(), "an older revision misses");
        assert!(cache.get(key(0), 5).is_none(), "a newer revision misses");
        assert_eq!(cache.get(key(0), 4).map(|e| e.mesh), Some(40));
        cache.put(key(0), entry(2, 100, 20), &mut dropped);
        assert_eq!(
            dropped.pop().map(|e| e.mesh),
            Some(20),
            "older entry refused"
        );
        assert_eq!(cache.get(key(0), 4).map(|e| e.mesh), Some(40));
        cache.put(key(0), entry(6, 150, 60), &mut dropped);
        assert_eq!(
            dropped.pop().map(|e| e.mesh),
            Some(40),
            "the old one is handed back"
        );
        assert_eq!(cache.bytes(), 150);
        assert_eq!(cache.get(key(0), 6).map(|e| e.mesh), Some(60));
        cache.invalidate(key(0), &mut dropped);
        assert!(cache.get(key(0), 6).is_none());
        assert_eq!((cache.len(), cache.bytes()), (0, 0));
    }

    #[test]
    fn a_forgotten_grid_leaves_the_cache_and_the_rest_keeps_its_order() {
        let other =
            |x: i32| ChunkKey::new(GridId::Body(BodyId(7)), LodKey::new(3, IVec3::new(x, 0, 0)));
        let mut cache = MemCache::new(10_000);
        let mut dropped = Vec::new();
        for x in 0..4 {
            cache.put(key(x), entry(0, 100, x as u32), &mut dropped);
            cache.put(other(x), entry(0, 10, 100 + x as u32), &mut dropped);
        }
        cache.forget_grid(GridId::Body(BodyId(2)), &mut dropped);
        assert_eq!(
            dropped.iter().map(|e| e.mesh).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!((cache.len(), cache.bytes()), (4, 40));
        for x in 0..4 {
            assert!(
                cache.get(key(x), 0).is_none(),
                "the removed grid's entry {x} is gone"
            );
        }
        // The other grid's entries stay, least recently used first as before.
        let mut lru = Lru::default();
        for x in 0..3 {
            lru.insert(x, x);
        }
        let mut out = Vec::new();
        lru.remove_where(|k| *k == 1, |v| out.push(v));
        assert_eq!(out, [1]);
        assert_eq!(lru.pop_oldest(), Some((0, 0)));
        assert_eq!(lru.pop_oldest(), Some((2, 2)));
    }
}
