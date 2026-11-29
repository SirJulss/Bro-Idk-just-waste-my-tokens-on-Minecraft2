//! Errors of the save crate.
//!
//! Damaged file contents are never an error and never a panic (contract §2.6): a damaged record
//! or pack reads as a miss and is reported through [`crate::PackStore::take_damaged_packs`].
//! Errors are what the caller can act on: a held lock, a misuse of the API or an operating system
//! failure.

use std::io;
use std::path::PathBuf;

use thiserror::Error;

use crate::record::{MAX_KEY_BYTES, MAX_VALUE_BYTES};

/// Why a pack store operation failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SaveError {
    /// Another writer holds the directory's `LOCK` file. The caller can open the directory with
    /// [`crate::PackStore::open_read_only`] instead.
    #[error("the pack store is locked by another writer")]
    Locked,

    /// The store was opened with [`crate::PackStore::open_read_only`] and cannot write.
    #[error("the pack store is read-only")]
    ReadOnly,

    /// A key longer than [`MAX_KEY_BYTES`].
    #[error("a key of {len} bytes exceeds the limit of {MAX_KEY_BYTES} bytes")]
    KeyTooLong {
        /// Length of the rejected key in bytes.
        len: usize,
    },

    /// A value longer than [`MAX_VALUE_BYTES`].
    #[error("a value of {len} bytes exceeds the limit of {MAX_VALUE_BYTES} bytes")]
    ValueTooLong {
        /// Length of the rejected value in bytes.
        len: usize,
    },

    /// A [`crate::PackConfig`] the store cannot work with.
    #[error("invalid pack configuration: {0}")]
    InvalidConfig(&'static str),

    /// Every generation number has been used: a pack named `pack-4294967295.cpk` exists, so no
    /// new pack can be named.
    #[error("{}: no pack generation number is left", .dir.display())]
    GenerationsExhausted {
        /// The store directory.
        dir: PathBuf,
    },

    /// The operating system reported an error for a file or directory of the store.
    #[error("{}: {source}", .path.display())]
    Io {
        /// The file or directory the operation was about.
        path: PathBuf,
        /// The operating system's reason.
        #[source]
        source: io::Error,
    },
}

impl SaveError {
    /// Wraps an I/O error together with the path it is about.
    pub(crate) fn io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
