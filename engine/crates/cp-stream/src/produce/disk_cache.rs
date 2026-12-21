//! The disk mesh cache (STREAMING.md §5.6, §7.9): a cp-save [`PackStore`] of meshes of the
//! levels `>=` [`crate::DiskCacheConfig::min_level`] (3; levels 0–2 are always rebuilt,
//! contract §6), for grids with a persistent salt only.
//!
//! **Key** (64 bytes, stored and compared verbatim by the pack store, little-endian):
//!
//! | bytes | field |
//! |---|---|
//! | 0..8 | `GeneratorIdentity::stable_hash` |
//! | 8..16 | grid salt = `hash_str(body key)` |
//! | 16 | level; bytes 17..20 zero |
//! | 20..32 | pos x, y, z as `i32` |
//! | 32..40 | `content_hash` |
//! | 40..44 | `MESH_FORMAT_VERSION` |
//! | 44..48 | `MESHER_VERSION` |
//! | 48..52 | `APRON_STAMP_VERSION` |
//! | 52..56 | `MESH_CODEC_VERSION` |
//! | 56..64 | `apron_stamp(key, state_keys)` |
//!
//! The session-local `revision` never enters it. **Value**: [`DISK_VALUE_VERSION`], the
//! chunk's class (0 Empty, 1 Opaque, 2 Mixed) and then `ChunkMesh::encode`. The class byte is
//! an addition to §5.6 (recorded as a deviation): a disk hit must give exactly the outcome of
//! a fresh build, class included, or the wall masks and the never-split rules of the frame
//! thread would depend on what the disk holds (I12).
//!
//! **Void records** (value version 2, a recorded deviation from §5.6, which stores meshes
//! only): a chunk whose build gives no uploaded quad (class Empty, or cells without a visible
//! face) is stored with an empty mesh, so that the next session does not sample it again. A
//! third of the level ≥ 3 builds of a flight are void; without their records a warm run
//! missed 35 % of its lookups (gate A14: 65 % hits) and filled those chunks again.
//!
//! Lookups run in jobs only; writes run on the housekeeping thread. A record that fails
//! decoding or validation (`ChunkMesh::decode`, the value header) counts as a miss and as
//! corrupt, and is *dead* for the rest of the session: it is not
//! read again until a fresh build replaces it (newest record wins in the pack store, which has
//! no delete). A second writer on the same directory (another process) gets the store
//! read-only: it reads, never writes.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cp_core::coords::LodKey;
use cp_mesh::{ChunkMesh, MESH_CODEC_VERSION, MESH_FORMAT_VERSION, MESHER_VERSION};
use cp_save::{PackConfig, PackStore, SaveError};
use cp_voxel::{APRON_STAMP_VERSION, NodeClass, VoxelSnapshot};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;

use crate::config::{DiskCacheConfig, StreamTables};
use crate::streamer::StreamError;

/// A disk-cache key (§5.6).
pub(crate) type DiskKey = [u8; 64];
const LEVEL_BYTE: usize = 16;

/// Version of the value layout: `[DISK_VALUE_VERSION, class]` before the codec bytes. 2: void
/// chunks are stored too, as an empty mesh, with the class byte 0 for Empty.
pub(crate) const DISK_VALUE_VERSION: u8 = 2;

/// The persistent key of a state the tables do not describe (never a registry key: the key
/// grammar has no `#`).
const UNKNOWN_STATE_KEY: &str = "#unknown-state";

/// A pack hit in a pack this many generations old is written again (STREAMING.md §7.9).
const REFRESH_AGE: u32 = 4;

/// The 64-byte key of §5.6 from its parts.
pub(crate) fn key_bytes(
    identity_hash: u64,
    salt: u64,
    key: LodKey,
    content_hash: u64,
    apron_stamp: u64,
) -> DiskKey {
    let mut out = [0_u8; 64];
    out[0..8].copy_from_slice(&identity_hash.to_le_bytes());
    out[8..16].copy_from_slice(&salt.to_le_bytes());
    out[LEVEL_BYTE] = key.level;
    out[20..24].copy_from_slice(&key.pos.x.to_le_bytes());
    out[24..28].copy_from_slice(&key.pos.y.to_le_bytes());
    out[28..32].copy_from_slice(&key.pos.z.to_le_bytes());
    out[32..40].copy_from_slice(&content_hash.to_le_bytes());
    out[40..44].copy_from_slice(&MESH_FORMAT_VERSION.to_le_bytes());
    out[44..48].copy_from_slice(&MESHER_VERSION.to_le_bytes());
    out[48..52].copy_from_slice(&APRON_STAMP_VERSION.to_le_bytes());
    out[52..56].copy_from_slice(&MESH_CODEC_VERSION.to_le_bytes());
    out[56..64].copy_from_slice(&apron_stamp.to_le_bytes());
    out
}

/// The disk key of chunk `key` of a grid with salt `salt`, from `snapshot` (its generator
/// identity and the override data around the chunk) and the content tables.
pub(crate) fn disk_key(
    snapshot: &VoxelSnapshot,
    salt: u64,
    key: LodKey,
    tables: &StreamTables,
) -> DiskKey {
    let identity = snapshot.base().identity().stable_hash();
    let stamp = snapshot.apron_stamp(key, |state| {
        tables
            .state_keys
            .get(state.index())
            .map_or(UNKNOWN_STATE_KEY, |k| &**k)
    });
    key_bytes(identity, salt, key, tables.content_hash, stamp)
}

/// The class byte of a value.
fn class_byte(class: NodeClass) -> u8 {
    match class {
        NodeClass::Empty => 0,
        NodeClass::Opaque => 1,
        NodeClass::Mixed => 2,
    }
}

/// The disk mesh cache; see the [module documentation](self). `Send + Sync`.
#[derive(Debug)]
pub(crate) struct DiskCache {
    store: PackStore,
    writable: bool,
    min_level: u8,
    /// Records found corrupt this session; skipped until a put replaces them.
    dead: Mutex<FxHashSet<DiskKey>>,
    hits: AtomicU64,
    misses: AtomicU64,
    corrupt: AtomicU64,
    write_errors: AtomicU64,
    read_error_logged: AtomicBool,
    write_error_logged: AtomicBool,
}

impl DiskCache {
    /// Opens the pack store in `config.dir` for writing; when another writer holds it, for
    /// reading only.
    ///
    /// # Errors
    /// [`StreamError::Disk`] when the directory cannot be created, locked or listed, or the
    /// limits are invalid.
    pub fn open(config: &DiskCacheConfig) -> Result<Self, StreamError> {
        let pack = PackConfig {
            budget_bytes: config.budget_bytes,
            pack_bytes: config.pack_bytes,
            refresh_age: REFRESH_AGE,
        };
        let disk_error =
            |error: SaveError| StreamError::Disk(format!("{}: {error}", config.dir.display()));
        let (store, writable) = match PackStore::open(&config.dir, pack) {
            Ok(store) => (store, true),
            Err(SaveError::Locked) => {
                log::warn!(
                    "cp-stream: the disk mesh cache {} is locked by another writer; reading only",
                    config.dir.display()
                );
                (
                    PackStore::open_read_only(&config.dir).map_err(disk_error)?,
                    false,
                )
            }
            Err(error) => return Err(disk_error(error)),
        };
        let cache = Self {
            store,
            writable,
            min_level: config.min_level,
            dead: Mutex::new(FxHashSet::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            corrupt: AtomicU64::new(0),
            write_errors: AtomicU64::new(0),
            read_error_logged: AtomicBool::new(false),
            write_error_logged: AtomicBool::new(false),
        };
        cache.report_damage();
        Ok(cache)
    }

    /// The finest level that uses the disk.
    pub fn min_level(&self) -> u8 {
        self.min_level
    }

    /// False when another writer holds the directory.
    pub fn writable(&self) -> bool {
        self.writable
    }

    /// Reads and decodes the record of `key`; `None` is a miss (no record, a dead or corrupt
    /// one, or a read error). A miss is counted here; the caller counts the hit with
    /// [`DiskCache::accept`] or turns it into a corrupt miss with [`DiskCache::reject`].
    pub fn lookup(&self, key: &DiskKey) -> Option<(NodeClass, ChunkMesh)> {
        if self.dead.lock().contains(key) {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let bytes = match self.store.get(key) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            Err(error) => {
                if !self.read_error_logged.swap(true, Ordering::Relaxed) {
                    log::warn!("cp-stream: disk mesh cache read failed: {error}");
                }
                self.misses.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        match decode_value(&bytes, key[LEVEL_BYTE]) {
            Ok(value) => Some(value),
            Err(message) => {
                log::debug!("cp-stream: corrupt disk mesh record: {message}");
                self.reject(key);
                None
            }
        }
    }

    /// Counts a lookup's record as a hit.
    pub fn accept(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    /// Counts the record of `key` as a corrupt miss and skips it for the rest of the session.
    pub fn reject(&self, key: &DiskKey) {
        self.corrupt.fetch_add(1, Ordering::Relaxed);
        self.misses.fetch_add(1, Ordering::Relaxed);
        self.dead.lock().insert(*key);
    }

    /// The value of a mesh of class `class`: the header and `ChunkMesh::encode`.
    pub fn encode_value(&self, class: NodeClass, mesh: &ChunkMesh) -> Vec<u8> {
        encode_value(class, mesh)
    }

    /// Stores a record (housekeeping thread). A failed write is counted and logged once.
    pub fn put(&self, key: &DiskKey, value: &[u8]) {
        if !self.writable {
            return;
        }
        match self.store.put(key, value) {
            Ok(()) => {
                let mut dead = self.dead.lock();
                if !dead.is_empty() {
                    dead.remove(key);
                }
            }
            Err(error) => {
                self.write_errors.fetch_add(1, Ordering::Relaxed);
                if !self.write_error_logged.swap(true, Ordering::Relaxed) {
                    log::warn!("cp-stream: disk mesh cache write failed: {error}");
                }
            }
        }
    }

    /// Logs the packs the store found damaged since the last call.
    pub fn report_damage(&self) {
        for pack in self.store.take_damaged_packs() {
            log::warn!("cp-stream: damaged disk mesh pack: {pack}");
        }
    }

    /// Makes the records put so far durable (shutdown).
    pub fn flush(&self) {
        if let Err(error) = self.store.flush() {
            log::warn!("cp-stream: disk mesh cache flush failed: {error}");
        }
    }

    /// `(hits, misses, corrupt, write errors)` so far.
    pub fn counters(&self) -> (u64, u64, u64, u64) {
        (
            self.hits.load(Ordering::Relaxed),
            self.misses.load(Ordering::Relaxed),
            self.corrupt.load(Ordering::Relaxed),
            self.write_errors.load(Ordering::Relaxed),
        )
    }

    /// Records in the store (tests).
    #[cfg(test)]
    pub fn records(&self) -> u64 {
        self.store.usage().records
    }
}

/// The value of a mesh: see the [module documentation](self).
pub(crate) fn encode_value(class: NodeClass, mesh: &ChunkMesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 231 + 8 * mesh.quads.len());
    out.push(DISK_VALUE_VERSION);
    out.push(class_byte(class));
    mesh.encode(&mut out);
    out
}

/// The class and mesh of a value; a message for anything else.
pub(crate) fn decode_value(bytes: &[u8], level: u8) -> Result<(NodeClass, ChunkMesh), String> {
    let [version, class, codec @ ..] = bytes else {
        return Err(format!("a record of {} bytes has no header", bytes.len()));
    };
    if *version != DISK_VALUE_VERSION {
        return Err(format!("value version {version}"));
    }
    let class = match class {
        0 => NodeClass::Empty,
        1 => NodeClass::Opaque,
        2 => NodeClass::Mixed,
        other => return Err(format!("class byte {other}")),
    };
    let mesh = ChunkMesh::decode_at_level(codec, level).map_err(|error| error.to_string())?;
    Ok((class, mesh))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use cp_core::coords::LodKey;
    use cp_core::math::IVec3;
    use cp_mesh::{MeshInput, MeshTables, Mesher};
    use cp_voxel::{NodeClass, PADDED_VOLUME, padded_index};

    use super::*;
    use crate::produce::tests_support::{TempDir, shaped_world, stream_tables};

    /// A small mesh: a 3 × 2 × 1 block of stone.
    fn mesh() -> ChunkMesh {
        let tables = stream_tables();
        let mut cells = vec![cp_core::ids::BlockStateId::AIR; PADDED_VOLUME];
        for x in 4..7 {
            for y in 2..4 {
                cells[padded_index(x, y, 9)] = cp_core::ids::BlockStateId(1);
            }
        }
        let input = MeshInput {
            cells: &cells,
            authored: None,
            level: 3,
            tables: MeshTables {
                flags: &tables.flags,
                render: &tables.render,
                cull_group: &tables.cull_group,
            },
        };
        Mesher::new().mesh(&input).expect("stone meshes")
    }

    fn config(dir: PathBuf) -> DiskCacheConfig {
        DiskCacheConfig {
            pack_bytes: 64 << 10,
            budget_bytes: 1 << 20,
            ..DiskCacheConfig::new(dir)
        }
    }

    #[test]
    fn the_key_layout_is_pinned() {
        let key = key_bytes(
            0x0102_0304_0506_0708,
            0x1112_1314_1516_1718,
            LodKey::new(5, IVec3::new(-1, 2, -3)),
            0x2122_2324_2526_2728,
            0x3132_3334_3536_3738,
        );
        // MESH_FORMAT_VERSION 4, MESHER_VERSION 2, APRON_STAMP_VERSION 1, MESH_CODEC_VERSION 1:
        // a version bump changes this golden on purpose.
        let golden: [u8; 64] = [
            0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, // identity
            0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // salt
            0x05, 0x00, 0x00, 0x00, // level, zero
            0xff, 0xff, 0xff, 0xff, // x = -1
            0x02, 0x00, 0x00, 0x00, // y = 2
            0xfd, 0xff, 0xff, 0xff, // z = -3
            0x28, 0x27, 0x26, 0x25, 0x24, 0x23, 0x22, 0x21, // content hash
            0x04, 0x00, 0x00, 0x00, // MESH_FORMAT_VERSION
            0x02, 0x00, 0x00, 0x00, // MESHER_VERSION
            0x01, 0x00, 0x00, 0x00, // APRON_STAMP_VERSION
            0x01, 0x00, 0x00, 0x00, // MESH_CODEC_VERSION
            0x38, 0x37, 0x36, 0x35, 0x34, 0x33, 0x32, 0x31, // apron stamp
        ];
        assert_eq!(key, golden);
        // The key of a real chunk takes the identity, the content hash and the apron stamp.
        let world = shaped_world();
        let snapshot = world.snapshot();
        let tables = stream_tables();
        let chunk = LodKey::new(3, IVec3::new(1, 2, -1));
        let real = disk_key(&snapshot, 77, chunk, &tables);
        let stamp = snapshot.apron_stamp(chunk, |s| &*tables.state_keys[s.index()]);
        assert_eq!(
            real,
            key_bytes(
                snapshot.base().identity().stable_hash(),
                77,
                chunk,
                tables.content_hash,
                stamp
            )
        );
    }

    #[test]
    fn values_round_trip_and_reject_foreign_headers() {
        let mesh = mesh();
        for class in [NodeClass::Opaque, NodeClass::Mixed] {
            let value = encode_value(class, &mesh);
            assert_eq!(decode_value(&value, 0), Ok((class, mesh.clone())));
        }
        // Void records (value version 2): an empty mesh under any class, Empty included.
        for class in [NodeClass::Empty, NodeClass::Opaque, NodeClass::Mixed] {
            let value = encode_value(class, &ChunkMesh::new());
            assert_eq!(decode_value(&value, 0), Ok((class, ChunkMesh::new())));
        }
        let value = encode_value(NodeClass::Mixed, &mesh);
        // Version 1 (meshes only) and any later version are foreign.
        for version in [1, DISK_VALUE_VERSION + 1] {
            let mut wrong_version = value.clone();
            wrong_version[0] = version;
            assert!(decode_value(&wrong_version, 0).is_err());
        }
        let mut wrong_class = value.clone();
        wrong_class[1] = 3;
        assert!(decode_value(&wrong_class, 0).is_err());
        assert!(decode_value(&value[..1], 0).is_err());
        assert!(decode_value(&value[..value.len() - 1], 0).is_err());
        // Every flipped bit of the codec part is an error or the same mesh, never a panic.
        for i in 2..value.len() {
            let mut flipped = value.clone();
            flipped[i] ^= 0x10;
            let _ = decode_value(&flipped, 0);
        }
    }

    #[test]
    fn one_byte_of_key_and_corrupt_values_are_misses() {
        let dir = TempDir::new("disk-unit");
        let cache = DiskCache::open(&config(dir.path().to_path_buf())).expect("opens");
        assert!(cache.writable());
        let key = key_bytes(1, 2, LodKey::new(4, IVec3::new(5, 6, 7)), 8, 9);
        let mesh = mesh();
        cache.put(&key, &encode_value(NodeClass::Mixed, &mesh));
        let (class, found) = cache.lookup(&key).expect("a hit");
        cache.accept();
        assert_eq!((class, found), (NodeClass::Mixed, mesh.clone()));
        for byte in 0..64 {
            let mut other = key;
            other[byte] ^= 1;
            assert!(cache.lookup(&other).is_none(), "byte {byte}");
        }
        // A value whose codec part is damaged (the pack's record hash is intact) is a corrupt
        // miss, and dead until a fresh put.
        let mut bad = encode_value(NodeClass::Opaque, &mesh);
        bad[10] ^= 0xff;
        cache.put(&key, &bad);
        assert!(cache.lookup(&key).is_none());
        assert!(cache.lookup(&key).is_none(), "dead");
        let (hits, misses, corrupt, _) = cache.counters();
        assert_eq!((hits, misses, corrupt), (1, 64 + 2, 1));
        cache.put(&key, &encode_value(NodeClass::Opaque, &mesh));
        assert_eq!(cache.lookup(&key).map(|(c, _)| c), Some(NodeClass::Opaque));
    }

    #[test]
    fn a_second_writer_reads_only() {
        let dir = TempDir::new("disk-lock");
        let first = Arc::new(DiskCache::open(&config(dir.path().to_path_buf())).expect("opens"));
        let key = key_bytes(1, 2, LodKey::new(3, IVec3::ZERO), 4, 5);
        first.put(&key, &encode_value(NodeClass::Mixed, &mesh()));
        let second = DiskCache::open(&config(dir.path().to_path_buf())).expect("read-only");
        assert!(first.writable() && !second.writable());
        assert!(
            second.lookup(&key).is_some(),
            "the record was on disk when it opened"
        );
        second.put(&key, b"never written");
        assert!(first.lookup(&key).is_some());
        assert_eq!(first.records(), 1);
    }
}
