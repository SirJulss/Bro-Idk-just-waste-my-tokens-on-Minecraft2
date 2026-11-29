//! The class cache (STREAMING.md §7.9, §7.10): what a build found out about a chunk.
//!
//! `ChunkKey → { class, subtree_empty, summary, revision }`, least recently used out first,
//! at most [`crate::StreamConfig::class_cache_entries`] (2^20) entries. Every result the frame
//! thread receives records its items; edits drop the dirty chunks
//! ([`crate::seam::Produce::invalidate`]). A request for a chunk the cache knows *void* at the
//! requested revision needs no job: a single is answered at once, a family child is delivered
//! without being built. Void chunks have no mesh to keep in the memory cache, and nodes are
//! freed 600 frames after their last use, so without this cache every return of the camera
//! would classify and sample the same air and buried chunks again. Frame thread only.

use cp_core::coords::ChunkKey;
use cp_voxel::NodeClass;

use crate::produce::mem_cache::Lru;
use crate::seam::{BuildOutcome, MeshSummary};

/// What the cache knows about one chunk at one revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ClassEntry {
    /// The snapshot revision the knowledge holds for.
    pub revision: u64,
    /// The chunk's class.
    pub class: NodeClass,
    /// True when the whole subtree is known air.
    pub subtree_empty: bool,
    /// The mesh summary, `None` for a void chunk.
    pub summary: Option<MeshSummary>,
}

impl ClassEntry {
    /// The entry of a build outcome; `None` for a failed build, which teaches nothing.
    pub fn of<M>(revision: u64, outcome: &BuildOutcome<M>) -> Option<Self> {
        match outcome {
            BuildOutcome::Void {
                class,
                subtree_empty,
            } => Some(Self {
                revision,
                class: *class,
                subtree_empty: *subtree_empty,
                summary: None,
            }),
            BuildOutcome::Mesh { class, summary, .. } => Some(Self {
                revision,
                class: *class,
                subtree_empty: false,
                summary: Some(*summary),
            }),
            BuildOutcome::Failed(_) => None,
        }
    }

    /// True for a chunk that needs no mesh.
    pub fn is_void(&self) -> bool {
        self.summary.is_none()
    }
}

/// The class cache; see the [module documentation](self).
#[derive(Debug)]
pub(crate) struct ClassCache {
    entries: Lru<ChunkKey, ClassEntry>,
    capacity: usize,
    hits: u64,
}

impl ClassCache {
    /// An empty cache of at most `capacity` entries (0 keeps nothing).
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Lru::default(),
            capacity,
            hits: 0,
        }
    }

    /// The `(class, subtree_empty)` of `key` when the cache knows it void at `revision`; a hit
    /// makes the entry the most recently used one.
    pub fn void(&mut self, key: ChunkKey, revision: u64) -> Option<(NodeClass, bool)> {
        let entry = self.entries.peek(&key)?;
        if entry.revision != revision || !entry.is_void() {
            return None;
        }
        let entry = *self.entries.get(&key)?;
        self.hits += 1;
        Some((entry.class, entry.subtree_empty))
    }

    /// The entry of `key` at `revision`, without touching it (tests).
    #[cfg(test)]
    pub fn peek(&self, key: ChunkKey, revision: u64) -> Option<ClassEntry> {
        self.entries
            .peek(&key)
            .copied()
            .filter(|entry| entry.revision == revision)
    }

    /// Records `entry` (an older revision than the one held is ignored) and evicts the least
    /// recently used entries beyond the capacity.
    pub fn put(&mut self, key: ChunkKey, entry: ClassEntry) {
        if self.capacity == 0 {
            return;
        }
        if self
            .entries
            .peek(&key)
            .is_some_and(|held| held.revision > entry.revision)
        {
            return;
        }
        self.entries.insert(key, entry);
        while self.entries.len() > self.capacity {
            if self.entries.pop_oldest().is_none() {
                break;
            }
        }
    }

    /// Drops what the cache knows about `key` (an edit changed it).
    pub fn invalidate(&mut self, key: ChunkKey) {
        self.entries.remove(&key);
    }

    /// Drops everything the cache knows about `grid` (the grid was removed; a grid added later
    /// under the same id counts its revisions from 0 again).
    pub fn forget_grid(&mut self, grid: cp_core::ids::GridId) {
        self.entries.remove_where(|key| key.grid == grid, |_| {});
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Requests and family children answered so far.
    pub fn hits(&self) -> u64 {
        self.hits
    }
}

#[cfg(test)]
mod tests {
    use cp_core::coords::{ChunkKey, LodKey};
    use cp_core::ids::{BodyId, GridId};
    use cp_core::math::IVec3;
    use cp_voxel::NodeClass;

    use super::*;

    fn key(x: i32) -> ChunkKey {
        ChunkKey::new(GridId::Body(BodyId(4)), LodKey::new(2, IVec3::new(x, 1, 2)))
    }

    fn void(revision: u64) -> ClassEntry {
        ClassEntry {
            revision,
            class: NodeClass::Empty,
            subtree_empty: true,
            summary: None,
        }
    }

    #[test]
    fn void_entries_answer_at_their_revision_only() {
        let mut cache = ClassCache::new(16);
        cache.put(key(0), void(3));
        assert_eq!(cache.void(key(0), 3), Some((NodeClass::Empty, true)));
        assert_eq!(cache.void(key(0), 4), None);
        assert_eq!(cache.void(key(1), 3), None);
        // A mesh entry is known but not void.
        cache.put(
            key(1),
            ClassEntry {
                revision: 0,
                class: NodeClass::Mixed,
                subtree_empty: false,
                summary: Some(crate::seam::MeshSummary::default()),
            },
        );
        assert_eq!(cache.void(key(1), 0), None);
        assert_eq!(
            cache.peek(key(1), 0).map(|e| e.class),
            Some(NodeClass::Mixed)
        );
        // Older revisions never replace newer ones; invalidation forgets.
        cache.put(key(0), void(2));
        assert_eq!(cache.peek(key(0), 3).map(|e| e.revision), Some(3));
        cache.invalidate(key(0));
        assert_eq!(cache.void(key(0), 3), None);
        assert_eq!(cache.hits(), 1);
    }

    #[test]
    fn the_class_cache_holds_at_most_its_capacity_least_recently_used_out() {
        let mut cache = ClassCache::new(3);
        for x in 0..3 {
            cache.put(key(x), void(0));
        }
        assert!(cache.void(key(0), 0).is_some());
        cache.put(key(3), void(0));
        assert_eq!(cache.len(), 3);
        assert!(
            cache.peek(key(1), 0).is_none(),
            "1 was the least recently used"
        );
        assert!(cache.peek(key(0), 0).is_some());
        let mut none = ClassCache::new(0);
        none.put(key(0), void(0));
        assert_eq!(none.len(), 0);
    }

    #[test]
    fn entries_of_outcomes() {
        let mesh: BuildOutcome<u8> = BuildOutcome::Mesh {
            class: NodeClass::Opaque,
            mesh: 1,
            summary: crate::seam::MeshSummary::default(),
        };
        let entry = ClassEntry::of(5, &mesh).expect("an entry");
        assert!(!entry.is_void() && !entry.subtree_empty && entry.revision == 5);
        let failed: BuildOutcome<u8> = BuildOutcome::Failed("x".into());
        assert!(ClassEntry::of(5, &failed).is_none());
    }
}
