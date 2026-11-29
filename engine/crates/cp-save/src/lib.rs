//! `cp-save`: persistence for the Cubeplanet engine.
//!
//! Responsibility (contract §6): saves as a manifest plus immutable generation-numbered files,
//! region files, sections and migrations, and the generic pack store behind cp-stream's disk mesh
//! cache. Milestone E3 builds the pack store ([`PackStore`], `docs/STREAMING.md` §7.9); the save
//! format follows with E8. The crate follows the determinism rules of contract §2.5: equal
//! sequences of operations give byte-identical files.
//!
//! Binding contracts: `engine/docs/ARCHITEKTUR.md` §6 and `engine/docs/STREAMING.md` §7.9.
//!
//! | module | contents |
//! |---|---|
//! | `pack` | [`PackStore`], [`PackConfig`], [`PackUsage`], [`DamagedPack`]: the store and its rules |
//! | `record` | the pack header and the records: [`MAX_KEY_BYTES`], [`MAX_VALUE_BYTES`], [`PACK_FORMAT_VERSION`], [`PACK_NAMESPACE`] |
//! | `index` | the index and the footer that seal a pack |
//! | `io` | positioned reads and writes (no memory mapping) |
//! | `error` | [`SaveError`] |
//!
//! ```
//! use cp_save::{PackConfig, PackStore};
//!
//! let dir = std::env::temp_dir().join(format!("cp-save-doc-{}", std::process::id()));
//! let store = PackStore::open(&dir, PackConfig::default())?;
//! store.put(b"key", b"first")?;
//! store.put(b"key", b"second")?;
//! assert_eq!(store.get(b"key")?.as_deref(), Some(&b"second"[..]));
//! assert_eq!(store.get(b"other")?, None);
//! drop(store);
//!
//! // The records survive a restart; a read-only store needs no lock.
//! let reader = PackStore::open_read_only(&dir)?;
//! assert_eq!(reader.get(b"key")?.as_deref(), Some(&b"second"[..]));
//! drop(reader);
//! std::fs::remove_dir_all(&dir).expect("remove the example directory");
//! # Ok::<(), cp_save::SaveError>(())
//! ```

#![forbid(unsafe_code)]

mod error;
mod index;
mod io;
mod pack;
mod record;

pub use error::SaveError;
pub use pack::{DamagedPack, PackConfig, PackStore, PackUsage};
pub use record::{MAX_KEY_BYTES, MAX_VALUE_BYTES, PACK_FORMAT_VERSION, PACK_NAMESPACE};
