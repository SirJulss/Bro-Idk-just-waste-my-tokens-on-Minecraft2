//! Work shared between the calls for one column of chunks (contract §9: generation ≤ 3 ms per
//! chunk).
//!
//! The `classify` of a chunk and the `fill` of its padded region that follows it evaluate the
//! same height columns, and every chunk of one column of chunks needs the same heights and the
//! same features. A [`ColumnMemo`] keeps them for the last [`MEMO_COLUMNS`] chunk columns that
//! were asked for. A value is computed once, by the first caller; callers that come while it is
//! being computed wait for it instead of computing it again. A computation that is cancelled
//! stores nothing and leaves the value to the next caller.
//!
//! The values are exactly what the plain evaluation gives: whichever thread computed them and
//! in whatever order the calls come, every cell is the same (contract §2.5 rule 2).

use std::collections::VecDeque;
use std::convert::Infallible;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};

use cp_voxel::Cancelled;

use crate::trees::Tree;

/// How many chunk columns a memo keeps (the oldest goes first). Chunks of one column are asked
/// for close together (a streaming batch orders them by distance), so a few dozen suffice; an
/// entry holds about 12 KB of heights and up to a few hundred KB of features.
pub(crate) const MEMO_COLUMNS: usize = 32;

/// A column of chunks: the chunks `(level, (x, *, z))`, in chunk coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColumnKey {
    pub(crate) level: u8,
    pub(crate) x: i64,
    pub(crate) z: i64,
}

/// The memoised values of one column of chunks.
pub(crate) struct ColumnEntry {
    key: ColumnKey,
    heights: OnceLock<Box<[f64]>>,
    heights_lock: Mutex<()>,
    trees: OnceLock<Box<[Tree]>>,
    trees_lock: Mutex<()>,
}

impl ColumnEntry {
    fn new(key: ColumnKey) -> Self {
        Self {
            key,
            heights: OnceLock::new(),
            heights_lock: Mutex::new(()),
            trees: OnceLock::new(),
            trees_lock: Mutex::new(()),
        }
    }

    /// Whether the heights are known or a caller is computing them right now (so that
    /// [`Self::heights`] would not compute them again unless that caller is cancelled).
    pub(crate) fn heights_known_or_coming(&self) -> bool {
        self.heights.get().is_some()
            || matches!(self.heights_lock.try_lock(), Err(TryLockError::WouldBlock))
    }

    /// The column's heights, computed by `compute` if no caller has done so yet.
    ///
    /// # Errors
    /// [`Cancelled`] when `compute` was cancelled.
    pub(crate) fn heights(
        &self,
        compute: impl FnOnce() -> Result<Box<[f64]>, Cancelled>,
    ) -> Result<&[f64], Cancelled> {
        once(&self.heights, &self.heights_lock, compute).map(|heights| &heights[..])
    }

    /// The column's features, computed by `compute` if no caller has done so yet.
    pub(crate) fn trees(&self, compute: impl FnOnce() -> Box<[Tree]>) -> &[Tree] {
        match once::<_, Infallible>(&self.trees, &self.trees_lock, || Ok(compute())) {
            Ok(trees) => trees,
            Err(never) => match never {},
        }
    }
}

/// The value of `cell`, computed once by `compute`: a caller that comes while another computes
/// it waits on `lock` and then takes that caller's value; an error stores nothing.
fn once<'a, V, E>(
    cell: &'a OnceLock<V>,
    lock: &Mutex<()>,
    compute: impl FnOnce() -> Result<V, E>,
) -> Result<&'a V, E> {
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let _computing = lock_ignoring_poison(lock);
    if let Some(value) = cell.get() {
        return Ok(value);
    }
    let value = compute()?;
    Ok(cell.get_or_init(|| value))
}

/// Locks a mutex whose data stays valid even if a holder panicked (the memo's data is written
/// once, completely, or not at all).
fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The memoised chunk columns of one source; clones of the source share it.
#[derive(Default)]
pub(crate) struct ColumnMemo {
    entries: Mutex<VecDeque<Arc<ColumnEntry>>>,
}

impl ColumnMemo {
    /// The entry of `key`, created (and the oldest entry dropped) if the memo has none. An
    /// entry stays usable while its holder keeps it, even after the memo dropped it.
    pub(crate) fn entry(&self, key: ColumnKey) -> Arc<ColumnEntry> {
        let mut entries = lock_ignoring_poison(&self.entries);
        if let Some(entry) = entries.iter().find(|entry| entry.key == key) {
            return Arc::clone(entry);
        }
        if entries.len() >= MEMO_COLUMNS {
            entries.pop_front();
        }
        let entry = Arc::new(ColumnEntry::new(key));
        entries.push_back(Arc::clone(&entry));
        entry
    }
}

impl fmt::Debug for ColumnMemo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ColumnMemo")
            .field("columns", &lock_ignoring_poison(&self.entries).len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn key(x: i64) -> ColumnKey {
        ColumnKey { level: 1, x, z: -3 }
    }

    #[test]
    fn values_are_computed_once_and_kept_for_the_last_columns() {
        let memo = ColumnMemo::default();
        let computed = AtomicUsize::new(0);
        let compute = || {
            computed.fetch_add(1, Ordering::Relaxed);
            Ok(vec![1.5, 2.5].into_boxed_slice())
        };
        let first = memo.entry(key(0));
        assert_eq!(first.heights(compute).unwrap(), &[1.5, 2.5]);
        assert_eq!(memo.entry(key(0)).heights(compute).unwrap(), &[1.5, 2.5]);
        assert_eq!(computed.load(Ordering::Relaxed), 1);
        // A cancelled computation stores nothing.
        let other = memo.entry(key(1));
        assert_eq!(other.heights(|| Err(Cancelled)), Err(Cancelled));
        assert_eq!(other.heights(compute).unwrap(), &[1.5, 2.5]);
        assert_eq!(computed.load(Ordering::Relaxed), 2);
        // After MEMO_COLUMNS other columns the first one is gone, but its holder keeps it.
        for x in 2..2 + MEMO_COLUMNS as i64 {
            let _ = memo.entry(key(x));
        }
        assert!(memo.entry(key(0)).heights.get().is_none());
        assert_eq!(first.heights(compute).unwrap(), &[1.5, 2.5]);
        assert_eq!(computed.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn concurrent_callers_share_one_computation() {
        let memo = ColumnMemo::default();
        let computed = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let entry = memo.entry(key(5));
                    let heights = entry
                        .heights(|| {
                            computed.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            Ok(vec![7.0; 4].into_boxed_slice())
                        })
                        .unwrap();
                    assert_eq!(heights, &[7.0; 4]);
                });
            }
        });
        assert_eq!(computed.load(Ordering::Relaxed), 1);
    }
}
