//! Gate A14's byte comparison (docs/STREAMING.md §9 A14): random entries of the disk mesh
//! cache that the acceptance's flights filled, byte for byte against fresh builds.
//!
//! **The entries.** After the second `flight` (a new process that read the cache the first
//! one filled), every pack of the cache directory is scanned for its records along the layout
//! cp-save documents for `PackStore` (header `CPPACK01`, records `CPR1` with key length,
//! value length, key, value and the FNV-1a hash of key and value, the index and footer of a
//! sealed pack after them); the store itself has no listing. Of the distinct keys
//! [`SAMPLE`] are drawn with a seeded generator, and each value is read through
//! `PackStore::get` on a read-only store, newest record first, as a flight reads it.
//!
//! **The fresh builds.** Each key names a chunk (level and position, bytes 16–32 of the key of
//! §5.6). The chunk is built again from a fresh session's snapshot along the single-chunk path
//! of cp-stream's build job (`produce/job.rs`): quick class, padded fill, class of the cells,
//! the mesher with the streamer's tables, and the value of `produce/disk_cache.rs`: value
//! version [`DISK_VALUE_VERSION`], the class byte and `ChunkMesh::encode`, an empty mesh for a
//! chunk without an uploaded quad. Its key is composed again too (generator identity, grid
//! salt, content hash, the format versions and the apron stamp): an entry counts as equal when
//! both its key and its value are byte-equal to the fresh build's.
//!
//! The family fills of the flights and this single fill must agree (§5.2), and so must the
//! codec on both sides: the comparison checks all of it end to end.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cp_core::coords::LodKey;
use cp_core::hash::{Rng, hash_bytes, hash_str};
use cp_core::ids::BlockStateId;
use cp_core::math::IVec3;
use cp_mesh::{
    ChunkMesh, Layer, MESH_CODEC_VERSION, MESH_FORMAT_VERSION, MESHER_VERSION, MeshInput,
    MeshTables, Mesher,
};
use cp_save::{PACK_FORMAT_VERSION, PACK_NAMESPACE, PackStore};
use cp_stream::{DiskCacheConfig, StreamTables};
use cp_voxel::{APRON_STAMP_VERSION, NodeClass, PADDED_VOLUME, VoxelSnapshot, padded_index};

use crate::Failure;
use crate::bench::REPORT_SCHEMA;
use crate::bench::stream::CubeSession;
use crate::json::Json;
use crate::scene::cube::HEIMAT;

/// Entries compared (gate A14).
pub const SAMPLE: usize = 200;
/// Seed of the draw of the entries.
pub const SAMPLE_SEED: u64 = 0x0A14_CACE;
/// Mismatches the report lists.
pub const LISTED_MISMATCHES: usize = 10;
/// The value layout of cp-stream's disk cache (`produce/disk_cache.rs`, `DISK_VALUE_VERSION`):
/// a version byte, the class byte, then the codec. A new version there fails the comparison.
pub const DISK_VALUE_VERSION: u8 = 2;
/// Bytes of a disk-cache key (§5.6).
pub const KEY_BYTES: usize = 64;
/// The persistent key cp-stream gives a state its tables do not describe.
const UNKNOWN_STATE_KEY: &str = "#unknown-state";

const PACK_MAGIC: &[u8; 8] = b"CPPACK01";
const RECORD_MAGIC: &[u8; 4] = b"CPR1";
const FOOTER_MAGIC: &[u8; 4] = b"CPI1";
const HEADER_BYTES: usize = 16;
const HEAD_BYTES: usize = 10;
const HASH_BYTES: usize = 8;
const FOOTER_BYTES: usize = 24;

/// What a scan of the cache directory found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackScan {
    /// Pack files read.
    pub packs: usize,
    /// Their bytes.
    pub bytes: u64,
    /// Records read, all keys.
    pub records: u64,
    /// The distinct keys of [`KEY_BYTES`] bytes, sorted.
    pub keys: Vec<[u8; KEY_BYTES]>,
    /// Packs or records that could not be read, described.
    pub damaged: Vec<String>,
}

fn u16_at(bytes: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([bytes[at], bytes[at + 1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut word = [0; 8];
    word.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(word)
}

/// The records of one pack's bytes: `(key, value)` ranges in file order, or why the pack
/// cannot be read; a damaged record ends the scan of an unsealed pack, as in cp-save.
fn pack_records(bytes: &[u8]) -> Result<(Vec<std::ops::Range<usize>>, Option<String>), String> {
    if bytes.len() < HEADER_BYTES
        || &bytes[..8] != PACK_MAGIC
        || u32_at(bytes, 8) != PACK_FORMAT_VERSION
        || bytes[12..16] != PACK_NAMESPACE
    {
        return Err("no pack header of this format and namespace".to_owned());
    }
    // A sealed pack ends with its footer; its records end where the index starts.
    let mut end = bytes.len();
    if bytes.len() >= HEADER_BYTES + FOOTER_BYTES {
        let footer = bytes.len() - FOOTER_BYTES;
        if &bytes[footer..footer + 4] == FOOTER_MAGIC {
            let index = u64_at(bytes, footer + 16);
            end = usize::try_from(index)
                .ok()
                .filter(|&index| (HEADER_BYTES..=footer).contains(&index))
                .ok_or_else(|| format!("its footer names the index offset {index}"))?;
        }
    }
    let mut keys = Vec::new();
    let mut at = HEADER_BYTES;
    while at + HEAD_BYTES <= end {
        if &bytes[at..at + 4] != RECORD_MAGIC {
            return Ok((keys, Some(format!("no record magic at byte {at}"))));
        }
        let key_len = u16_at(bytes, at + 4);
        let value_len = u32_at(bytes, at + 6) as usize;
        let body = at + HEAD_BYTES;
        let record_end = body + key_len + value_len + HASH_BYTES;
        if record_end > end {
            return Ok((keys, Some(format!("a record cut off at byte {at}"))));
        }
        if hash_bytes(&bytes[body..body + key_len + value_len])
            != u64_at(bytes, body + key_len + value_len)
        {
            return Ok((keys, Some(format!("a record at byte {at} fails its hash"))));
        }
        keys.push(body..body + key_len);
        at = record_end;
    }
    Ok((keys, None))
}

/// Scans the packs (`pack-*.cpk`) of `dir` for their keys.
///
/// # Errors
/// A [`Failure`] when the directory cannot be listed or a pack cannot be read.
pub fn scan(dir: &Path) -> Result<PackScan, Failure> {
    let listed = std::fs::read_dir(dir)
        .map_err(|error| Failure::new(format!("cannot list {}: {error}", dir.display())))?;
    let mut packs: Vec<PathBuf> = listed
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("pack-") && name.ends_with(".cpk"))
        })
        .collect();
    packs.sort();
    let mut scan = PackScan::default();
    let mut keys = BTreeSet::new();
    for path in packs {
        let bytes = std::fs::read(&path)
            .map_err(|error| Failure::new(format!("cannot read {}: {error}", path.display())))?;
        scan.packs += 1;
        scan.bytes += bytes.len() as u64;
        match pack_records(&bytes) {
            Ok((ranges, problem)) => {
                scan.records += ranges.len() as u64;
                for range in ranges {
                    if let Ok(key) = <[u8; KEY_BYTES]>::try_from(&bytes[range]) {
                        keys.insert(key);
                    }
                }
                if let Some(problem) = problem {
                    scan.damaged.push(format!("{}: {problem}", path.display()));
                }
            }
            Err(problem) => scan.damaged.push(format!("{}: {problem}", path.display())),
        }
    }
    scan.keys = keys.into_iter().collect();
    Ok(scan)
}

/// `count` distinct indices of `0..len` drawn with the seeded generator (all of them when
/// there are fewer), ascending.
#[must_use]
pub fn draw(len: usize, count: usize, seed: u64) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..len).collect();
    let take = count.min(len);
    let mut rng = Rng::new(seed, 0);
    for i in 0..take {
        // Lengths beyond u32 do not occur: a pack store holds far fewer records.
        let j = i + rng.range_u32(0, (len - i) as u32) as usize;
        indices.swap(i, j);
    }
    indices.truncate(take);
    indices.sort_unstable();
    indices
}

/// The chunk a disk-cache key names (§5.6: the level at byte 16, the position at 20–32).
#[must_use]
pub fn key_chunk(key: &[u8; KEY_BYTES]) -> LodKey {
    let at = |offset: usize| u32_at(key, offset) as i32;
    LodKey::new(key[16], IVec3::new(at(20), at(24), at(28)))
}

/// The disk-cache key of `chunk` in a grid with salt `salt` (cp-stream's `disk_key`).
#[must_use]
pub fn expected_key(
    snapshot: &VoxelSnapshot,
    salt: u64,
    chunk: LodKey,
    tables: &StreamTables,
) -> [u8; KEY_BYTES] {
    let stamp = snapshot.apron_stamp(chunk, |state| {
        tables
            .state_keys
            .get(state.index())
            .map_or(UNKNOWN_STATE_KEY, |key| &**key)
    });
    let mut out = [0_u8; KEY_BYTES];
    out[0..8].copy_from_slice(&snapshot.base().identity().stable_hash().to_le_bytes());
    out[8..16].copy_from_slice(&salt.to_le_bytes());
    out[16] = chunk.level;
    out[20..24].copy_from_slice(&chunk.pos.x.to_le_bytes());
    out[24..28].copy_from_slice(&chunk.pos.y.to_le_bytes());
    out[28..32].copy_from_slice(&chunk.pos.z.to_le_bytes());
    out[32..40].copy_from_slice(&tables.content_hash.to_le_bytes());
    out[40..44].copy_from_slice(&MESH_FORMAT_VERSION.to_le_bytes());
    out[44..48].copy_from_slice(&MESHER_VERSION.to_le_bytes());
    out[48..52].copy_from_slice(&APRON_STAMP_VERSION.to_le_bytes());
    out[52..56].copy_from_slice(&MESH_CODEC_VERSION.to_le_bytes());
    out[56..64].copy_from_slice(&stamp.to_le_bytes());
    out
}

/// The value of a chunk of class `class` with `mesh` (cp-stream's `encode_value`).
#[must_use]
pub fn value_bytes(class: NodeClass, mesh: &ChunkMesh) -> Vec<u8> {
    let mut out = vec![
        DISK_VALUE_VERSION,
        match class {
            NodeClass::Empty => 0,
            NodeClass::Opaque => 1,
            NodeClass::Mixed => 2,
        },
    ];
    mesh.encode(&mut out);
    out
}

/// The class of a padded chunk's 32³ interior cells (cp-stream's `class_of_cells`): all air
/// Empty, all opaque Opaque, else Mixed.
fn class_of_cells(cells: &[BlockStateId], flags: &[cp_core::block::BlockFlags]) -> NodeClass {
    let (mut solid, mut open) = (false, false);
    for y in 0..32 {
        for z in 0..32 {
            let row = padded_index(0, y, z);
            for &state in &cells[row..row + 32] {
                solid |= state != BlockStateId::AIR;
                open |= !flags
                    .get(state.index())
                    .is_some_and(|f| f.contains(cp_core::block::BlockFlags::OPAQUE));
            }
        }
    }
    match (solid, open) {
        (false, _) => NodeClass::Empty,
        (true, false) => NodeClass::Opaque,
        (true, true) => NodeClass::Mixed,
    }
}

/// Quads a streamed chunk uploads (§5.3): every regular range, the walls of the opaque and
/// fluid layers.
fn uploaded_quads(mesh: &ChunkMesh) -> usize {
    Layer::ALL
        .iter()
        .map(|&layer| {
            let ranges = mesh.layer(layer);
            ranges.regular_len()
                + if layer == Layer::Cutout {
                    0
                } else {
                    ranges.wall_len()
                }
        })
        .sum()
}

/// A fresh build of `chunk`: its value (see the module documentation) and whether it is a void
/// record (no uploaded quad).
///
/// # Errors
/// The mesher's message when the chunk cannot be meshed.
pub fn fresh_value(
    snapshot: &VoxelSnapshot,
    chunk: LodKey,
    tables: &StreamTables,
) -> Result<(Vec<u8>, bool), String> {
    let void = |class| Ok((value_bytes(class, &ChunkMesh::new()), true));
    let class = snapshot.classify(chunk);
    if class == NodeClass::Empty {
        return void(class);
    }
    let never = || false;
    let cells = vec![BlockStateId::AIR; PADDED_VOLUME].into_boxed_slice();
    let padded = snapshot
        .try_sample_padded_with(chunk, &never, cells)
        .map_err(|_| "the padded fill was cancelled".to_owned())?;
    let class = class_of_cells(padded.cells(), &tables.flags);
    if class == NodeClass::Empty {
        return void(class);
    }
    let input = MeshInput {
        cells: padded.cells(),
        authored: padded.authored(),
        level: chunk.level,
        tables: MeshTables {
            flags: &tables.flags,
            render: &tables.render,
            cull_group: &tables.cull_group,
        },
    };
    let mut mesh = ChunkMesh::new();
    Mesher::new()
        .mesh_into(&input, &mut mesh)
        .map_err(|error| format!("meshing {chunk:?}: {error}"))?;
    if uploaded_quads(&mesh) == 0 {
        return void(class);
    }
    Ok((value_bytes(class, &mesh), false))
}

/// One entry that is not equal to its fresh build.
fn mismatch_json(
    chunk: LodKey,
    key_equal: bool,
    stored: Option<&[u8]>,
    fresh: &Result<(Vec<u8>, bool), String>,
) -> Json {
    let fresh_bytes = fresh.as_ref().ok().map(|(bytes, _)| bytes);
    let first_difference = stored.zip(fresh_bytes).and_then(|(a, b)| {
        a.iter()
            .zip(b.iter())
            .position(|(x, y)| x != y)
            .or((a.len() != b.len()).then(|| a.len().min(b.len())))
    });
    Json::object()
        .with("level", chunk.level)
        .with(
            "pos",
            vec![
                Json::from(chunk.pos.x),
                Json::from(chunk.pos.y),
                Json::from(chunk.pos.z),
            ],
        )
        .with("key_equal", key_equal)
        .with("stored_bytes", stored.map(<[u8]>::len))
        .with("stored_header", stored.map(|v| hex(&v[..v.len().min(2)])))
        .with("fresh_bytes", fresh_bytes.map(Vec::len))
        .with(
            "fresh_header",
            fresh_bytes.map(|v| hex(&v[..v.len().min(2)])),
        )
        .with("fresh_error", fresh.as_ref().err().map(String::as_str))
        .with("first_difference", first_difference)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Compares [`SAMPLE`] random entries of the cache in `dir` with fresh builds from `session`'s
/// snapshot (see the module documentation).
///
/// # Errors
/// A [`Failure`] when the directory cannot be scanned or the store cannot be opened.
pub fn check(dir: &Path, session: &CubeSession) -> Result<Json, Failure> {
    let scan = scan(dir)?;
    let store = PackStore::open_read_only(dir).map_err(|error| {
        Failure::new(format!(
            "cannot open the cache {} to read: {error}",
            dir.display()
        ))
    })?;
    let snapshot = session.world.snapshot();
    let tables = session.world.streamer().tables();
    let salt = hash_str(HEIMAT);
    let drawn = draw(scan.keys.len(), SAMPLE, SAMPLE_SEED);
    let (mut found, mut keys_equal, mut equal, mut voids) = (0_usize, 0_usize, 0_usize, 0_usize);
    let mut levels = [0_u32; 11];
    let mut mismatches = Vec::new();
    let mut mismatched = 0_usize;
    for &index in &drawn {
        let key = &scan.keys[index];
        let chunk = key_chunk(key);
        levels[usize::from(chunk.level).min(10)] += 1;
        let stored = store
            .get(key)
            .map_err(|error| Failure::new(format!("reading the cache: {error}")))?;
        found += usize::from(stored.is_some());
        let key_equal = expected_key(snapshot, salt, chunk, tables) == *key;
        keys_equal += usize::from(key_equal);
        let fresh = fresh_value(snapshot, chunk, tables);
        let same = key_equal
            && matches!((&stored, &fresh), (Some(stored), Ok((fresh, _))) if stored == fresh);
        if same {
            equal += 1;
            voids += usize::from(matches!(fresh, Ok((_, true))));
        } else {
            mismatched += 1;
            if mismatches.len() < LISTED_MISMATCHES {
                mismatches.push(mismatch_json(chunk, key_equal, stored.as_deref(), &fresh));
            }
        }
    }
    let config = DiskCacheConfig::new(dir.to_path_buf());
    let limit = config.budget_bytes + config.pack_bytes;
    Ok(Json::object()
        .with("schema", REPORT_SCHEMA)
        .with("mode", "cache-entries")
        .with(
            "method",
            "every pack of the cache directory scanned for its keys (cp-save's documented pack \
             layout), the sample drawn from the distinct keys with a seeded PCG generator, \
             each value read through PackStore::get on a read-only store; the chunk the key \
             names built again from a fresh session's snapshot along cp-stream's single-chunk \
             path (quick class, padded fill, class of the cells, mesher with the streamer's \
             tables, value version 2, class byte, ChunkMesh::encode; an empty mesh without an \
             uploaded quad) and its key composed again; equal means both key and value \
             byte-equal",
        )
        .with("directory", dir.display().to_string())
        .with("packs", scan.packs)
        .with("pack_bytes_total", scan.bytes)
        .with("records", scan.records)
        .with("distinct_keys", scan.keys.len())
        .with(
            "damaged",
            scan.damaged
                .iter()
                .map(|problem| Json::from(problem.as_str()))
                .collect::<Vec<_>>(),
        )
        .with("sample_seed", SAMPLE_SEED)
        .with("sampled", drawn.len())
        .with(
            "sampled_by_level",
            levels.iter().map(|&n| Json::from(n)).collect::<Vec<_>>(),
        )
        .with("found", found)
        .with("keys_equal", keys_equal)
        .with("byte_equal", equal)
        .with("byte_equal_void_records", voids)
        .with("mismatched", mismatched)
        .with("mismatches", mismatches)
        .with("budget_bytes", config.budget_bytes)
        .with("pack_limit_bytes", config.pack_bytes)
        .with("within_budget", scan.bytes <= limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pack of the layout cp-save documents, with `records` and, when `sealed`, an index
    /// and a footer.
    fn pack(records: &[(&[u8], &[u8])], sealed: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(PACK_MAGIC);
        out.extend_from_slice(&PACK_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&PACK_NAMESPACE);
        let mut index = Vec::new();
        for (key, value) in records {
            let start = out.len() as u64;
            out.extend_from_slice(RECORD_MAGIC);
            out.extend_from_slice(&(key.len() as u16).to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(value);
            let hash = hash_bytes(&out[start as usize + HEAD_BYTES..]);
            out.extend_from_slice(&hash.to_le_bytes());
            index.push((hash_bytes(key), start, (out.len() as u64 - start) as u32));
        }
        if sealed {
            let index_offset = out.len() as u64;
            for (hash, offset, len) in &index {
                out.extend_from_slice(&hash.to_le_bytes());
                out.extend_from_slice(&offset.to_le_bytes());
                out.extend_from_slice(&len.to_le_bytes());
            }
            out.extend_from_slice(FOOTER_MAGIC);
            out.extend_from_slice(&(index.len() as u32).to_le_bytes());
            out.extend_from_slice(&0_u64.to_le_bytes());
            out.extend_from_slice(&index_offset.to_le_bytes());
        }
        out
    }

    #[test]
    fn packs_written_by_cp_save_are_scanned_for_their_keys() {
        // The real store writes packs the scan reads: three keys, one of them twice.
        let dir = std::env::temp_dir().join(format!("cpe-disk-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let store = PackStore::open(&dir, cp_save::PackConfig::default()).expect("a store");
            for (key, value) in [
                ([1_u8; KEY_BYTES], &b"first"[..]),
                ([2_u8; KEY_BYTES], b"second"),
                ([1_u8; KEY_BYTES], b"newer"),
                ([3_u8; KEY_BYTES], b"third"),
            ] {
                store.put(&key, value).expect("a put");
            }
        }
        let scan = scan(&dir).expect("the directory scans");
        assert_eq!(scan.packs, 1, "{scan:?}");
        assert_eq!(scan.records, 4);
        assert!(scan.damaged.is_empty(), "{:?}", scan.damaged);
        assert_eq!(
            scan.keys,
            vec![[1_u8; KEY_BYTES], [2_u8; KEY_BYTES], [3_u8; KEY_BYTES]]
        );
        let store = PackStore::open_read_only(&dir).expect("read only");
        assert_eq!(
            store.get(&[1_u8; KEY_BYTES]).expect("a get").as_deref(),
            Some(&b"newer"[..])
        );
        drop(store);
        std::fs::remove_dir_all(&dir).expect("the scratch directory can be removed");
    }

    #[test]
    fn sealed_unsealed_and_damaged_packs_scan_as_cp_save_reads_them() {
        let records: [(&[u8], &[u8]); 2] = [(&[7; KEY_BYTES], b"one"), (&[9; 5], b"short key")];
        for sealed in [true, false] {
            let bytes = pack(&records, sealed);
            let (ranges, problem) = pack_records(&bytes).expect("a pack");
            assert_eq!(ranges.len(), 2, "sealed {sealed}");
            assert_eq!(problem, None, "sealed {sealed}");
            assert_eq!(&bytes[ranges[0].clone()], &[7; KEY_BYTES][..]);
        }
        // A cut-off tail and a flipped byte end the scan with a note; a foreign header is no
        // pack at all.
        let whole = pack(&records, false);
        let (ranges, problem) = pack_records(&whole[..whole.len() - 3]).expect("a pack");
        assert_eq!(ranges.len(), 1);
        assert!(problem.is_some_and(|p| p.contains("cut off")));
        let mut flipped = whole.clone();
        flipped[HEADER_BYTES + HEAD_BYTES + 2] ^= 1;
        let (ranges, problem) = pack_records(&flipped).expect("a pack");
        assert!(ranges.is_empty() && problem.is_some_and(|p| p.contains("hash")));
        let mut foreign = whole;
        foreign[12] = b'X';
        assert!(pack_records(&foreign).is_err());
    }

    #[test]
    fn keys_name_their_chunk_and_the_draw_is_seeded() {
        let mut key = [0_u8; KEY_BYTES];
        key[16] = 5;
        key[20..24].copy_from_slice(&(-1_i32).to_le_bytes());
        key[24..28].copy_from_slice(&2_i32.to_le_bytes());
        key[28..32].copy_from_slice(&(-3_i32).to_le_bytes());
        assert_eq!(key_chunk(&key), LodKey::new(5, IVec3::new(-1, 2, -3)));
        let first = draw(1_000, SAMPLE, SAMPLE_SEED);
        assert_eq!(first.len(), SAMPLE);
        assert_eq!(first, draw(1_000, SAMPLE, SAMPLE_SEED));
        assert!(first.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(first.iter().all(|&index| index < 1_000));
        assert_ne!(first, draw(1_000, SAMPLE, SAMPLE_SEED + 1));
        assert_eq!(draw(7, SAMPLE, 1), (0..7).collect::<Vec<_>>());
        // An Empty chunk is stored as its class and the empty mesh.
        let void = value_bytes(NodeClass::Empty, &ChunkMesh::new());
        assert_eq!(&void[..2], &[DISK_VALUE_VERSION, 0]);
    }
}
