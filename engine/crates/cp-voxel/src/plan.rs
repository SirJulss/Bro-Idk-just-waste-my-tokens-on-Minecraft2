//! Planning queries of a snapshot (STREAMING.md §3.2): the base's declared shape and whether
//! edits reach into a chunk. Streaming plans with them on the frame thread, which never
//! evaluates a generator field (STREAMING.md I6): none of them fills, classifies or reads a
//! chunk, and none takes a lock. The shape is O(1); the edit check is one lookup in the
//! snapshot's layer map (a scan of the top level's layers inside the key only for keys above
//! the top level).

use cp_core::coords::LodKey;

use crate::base::{NodeClass, SourceShape};
use crate::snapshot::VoxelSnapshot;

impl VoxelSnapshot {
    /// The base's declared shape ([`crate::BaseSource::shape`]), without the edits; see
    /// [`VoxelSnapshot::quick_class`] for answers that include them.
    #[inline]
    #[must_use]
    pub fn shape(&self) -> Option<SourceShape> {
        self.base.shape()
    }

    /// True when an override layer lies inside `key`: an edit of the snapshot (a level-0
    /// override, or a pyramid layer above one) touches a cell of `key` or of a descendant.
    ///
    /// Equals `has_layer_within(key, min(key.level, top_level))`: every level-0 override
    /// leaves a layer on every pyramid level up to the top level, so below it one lookup of
    /// `key`'s own layer answers, and above it the top level's layers inside `key` do. Edits
    /// of face neighbours do not count (they change halos, not the chunk's cells).
    #[must_use]
    pub fn edited_within(&self, key: LodKey) -> bool {
        if key.level <= self.top_level {
            // The only chunk of `key.level` inside `key` is `key` itself.
            self.layers.layer(key).is_some()
        } else {
            self.layers.has_layer_within(key, self.top_level)
        }
    }

    /// The class of the composite chunk `key` from the declared shape alone
    /// ([`SourceShape::class_of`]): `Some(Empty)` or `Some(Opaque)` when the shape proves it
    /// and no edit lies inside `key` ([`VoxelSnapshot::edited_within`]), else `None`
    /// (unknown). Never `Some(Mixed)`, never asks the base.
    #[must_use]
    pub fn quick_class(&self, key: LodKey) -> Option<NodeClass> {
        // The shape first: it is cheaper than the layer lookup, which only matters for a claim.
        let class = self.shape()?.class_of(key)?;
        (!self.edited_within(key)).then_some(class)
    }

    /// Like [`VoxelSnapshot::subtree_empty`] from the declared shape alone: `true` when the
    /// shape proves `key` and all its descendants air ([`SourceShape::subtree_empty`]) and no
    /// edit lies inside `key`. `false` means unknown.
    #[must_use]
    pub fn quick_subtree_empty(&self, key: LodKey) -> bool {
        self.shape().is_some_and(|shape| shape.subtree_empty(key)) && !self.edited_within(key)
    }
}
