//! Small typed ids of the streaming API (STREAMING.md §3.3–§3.5).

/// Names one view (camera) across frames. A frame's [`crate::ViewDesc`]s are matched to the
/// per-grid [`crate::GridView`]s by this id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(pub u32);

/// A chunk held by a [`crate::RenderSink`]: the sink's handle, returned by
/// [`crate::RenderSink::insert`] and [`crate::RenderSink::apply_group`]. Unique while the chunk
/// is held; the sink may reuse it after [`crate::RenderSink::remove`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SinkChunk(pub u64);

/// One transition (a parent and its eight children, STREAMING.md §2.1 "family"). Ids increase
/// with every family the streamer opens and are never reused within one streamer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FamilyId(pub u64);
