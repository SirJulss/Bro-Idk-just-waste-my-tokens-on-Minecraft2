//! The pack store (STREAMING.md §7.9): a generic, budgeted, append-only key-value store in
//! immutable pack files. cp-stream keeps its disk mesh cache in one. The byte layout lives in
//! `record.rs` (header, records) and `index.rs` (index, footer); the rules are documented on
//! [`PackStore`].

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use cp_core::hash::hash_bytes;

use crate::error::SaveError;
use crate::index::{self, ENTRY_BYTES, FOOTER_BYTES, IndexEntry};
use crate::io::{read_exact_at, write_all_at};
use crate::record::{
    self, HEAD_BYTES, HEADER_BYTES, MAX_KEY_BYTES, MAX_VALUE_BYTES, RECORD_OVERHEAD,
};

/// Name of the lock file the writer holds.
const LOCK_FILE: &str = "LOCK";

/// Read buffer of a pack scan in bytes.
const SCAN_BUFFER_BYTES: usize = 64 << 10;

/// Read handles a pack has at most, and the writer opens for each new pack: up to this many gets
/// of one pack read at the same time, each through a handle of its own; more share one.
const HANDLES_PER_PACK: usize = 4;

/// Read handles a store keeps open at most, over all packs. The bound keeps the number of open
/// files independent of the number of packs, which only the byte budget limits (packs of a few
/// KiB, one per short writer session, fit the default budget by the hundred thousand).
const READ_HANDLES: usize = 64;

/// Size limits of a writable [`PackStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackConfig {
    /// Upper bound of the summed size of all pack files in bytes (default 1 GiB). After every
    /// write the oldest packs are deleted until the sum fits. The pack being written is never
    /// deleted, so a single record larger than the budget keeps the sum above it until a newer
    /// pack replaces that one.
    pub budget_bytes: u64,
    /// Size of one pack file in bytes (default 64 MiB): a pack is sealed before a record would
    /// make it, index and footer included, larger than this. A record that alone is larger gets
    /// a pack of its own. At least [`PackConfig::MIN_PACK_BYTES`] and at most `budget_bytes`.
    pub pack_bytes: u64,
    /// A hit in a pack more than this many generations older than the current pack is written
    /// again into the current pack (default 4).
    pub refresh_age: u32,
}

impl PackConfig {
    /// Smallest accepted [`PackConfig::pack_bytes`] (4 KiB).
    pub const MIN_PACK_BYTES: u64 = 4 << 10;

    fn validate(&self) -> Result<(), SaveError> {
        if self.pack_bytes < Self::MIN_PACK_BYTES {
            return Err(SaveError::InvalidConfig(
                "pack_bytes must be at least 4 KiB",
            ));
        }
        if self.budget_bytes < self.pack_bytes {
            return Err(SaveError::InvalidConfig(
                "budget_bytes must be at least pack_bytes",
            ));
        }
        Ok(())
    }
}

impl Default for PackConfig {
    /// The defaults of STREAMING.md §7.9: a 1 GiB budget in packs of 64 MiB, refresh after 4
    /// generations.
    fn default() -> Self {
        Self {
            budget_bytes: 1 << 30,
            pack_bytes: 64 << 20,
            refresh_age: 4,
        }
    }
}

/// Counters of a [`PackStore`], see [`PackStore::usage`]. Counts are since the store was opened.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackUsage {
    /// Pack files the store holds: sealed, unsealed, unreadable and the one being written.
    pub packs: u32,
    /// Summed size of those files in bytes; the budget bounds this sum.
    pub bytes: u64,
    /// Readable records: keys whose newest record a get would read. A key shadowed by a newer
    /// key with the same FNV-1a hash is not counted.
    pub records: u64,
    /// Gets that returned a value.
    pub hits: u64,
    /// Gets that returned `None`, damaged records included.
    pub misses: u64,
    /// Damage found: records that failed validation on a get, pack tails that a scan could not
    /// read, indexes that failed their hash and files without a pack header.
    pub corrupt: u64,
    /// Packs deleted by the budget.
    pub evicted_packs: u64,
}

/// A pack file the store could not read completely: damaged, cut off, of another format version
/// or namespace, or refused by the operating system.
///
/// Reported once per pack and store by [`PackStore::take_damaged_packs`], so that the caller can
/// log it (cp-save has no logger).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DamagedPack {
    /// The pack file.
    pub path: PathBuf,
    /// What is wrong, e.g. "record at byte 4112 fails its FNV-1a hash".
    pub detail: String,
}

impl fmt::Display for DamagedPack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.detail)
    }
}

/// A store of values up to [`MAX_VALUE_BYTES`] under keys up to [`MAX_KEY_BYTES`] in one
/// directory (STREAMING.md §7.9).
///
/// # Files
/// The directory holds `LOCK`, which the single writer locks while it is open, and packs named
/// `pack-{generation:010}.cpk`. The generation is a counter, never a clock: a new pack is one
/// higher than every name present when the writer opened, so names are never reused. Other
/// files are ignored. All integers are little-endian:
///
/// | part | bytes |
/// |---|---|
/// | header | `CPPACK01`, format u32 ([`PACK_FORMAT_VERSION`](crate::PACK_FORMAT_VERSION)), namespace `[u8; 4]` ([`PACK_NAMESPACE`](crate::PACK_NAMESPACE)): 16 B |
/// | record | `CPR1`, key length u16, value length u32, key, value, FNV-1a 64 of key‖value: 18 B + key + value |
/// | index | per record in file order: FNV-1a 64 of the key u64, record offset u64, record length u32: 20 B each |
/// | footer | `CPI1`, record count u32, FNV-1a 64 of the index u64, index offset u64: 24 B, the end of the file |
///
/// A pack is written front to back and never truncated or rewritten. Sealing appends the index
/// and then the footer. A pack without a footer (its writer crashed, or it was cut off) is
/// scanned record by record on every open, up to the first record whose length or hash is bad,
/// and stays as it is; new records always go to a new pack.
///
/// # Rules
/// - **Newest wins.** The in-memory index maps the FNV-1a hash of each key to its newest record.
///   A get compares the stored key verbatim, so two keys with the same hash never give a false
///   hit: the older one is shadowed and reads as a miss.
/// - **Damage is a miss.** A record whose head, length or hash is bad reads as a miss, leaves the
///   index (later gets miss at once) and is reported once per pack through
///   [`PackStore::take_damaged_packs`]. A sealed pack whose index fails its hash contributes no
///   record at all (corrupt = miss): it is damaged, or a power loss soon after sealing kept part
///   of the index off the disk (seals do not sync; [`PackStore::flush`] does).
/// - **Budget.** After every write the oldest packs, except the one being written, are deleted
///   while the summed size of all packs exceeds [`PackConfig::budget_bytes`]. Unsealed and
///   unreadable packs are deleted in their turn like sealed ones.
/// - **Refresh.** A hit in a pack more than [`PackConfig::refresh_age`] generations older than the
///   current pack is written again into the current pack: eviction by age is LRU by generation.
///   While a put waits or another thread writes, the refresh is skipped and the next hit of the
///   key tries again, so refreshing readers never starve the writer.
/// - **One writer.** [`PackStore::open`] locks `dir/LOCK` (`File::try_lock`); a second writer gets
///   [`SaveError::Locked`] and can fall back to [`PackStore::open_read_only`]. A read-only store
///   knows the records the packs held when it opened; opened while a writer appends, it may meet
///   the record being written as a cut-off tail.
/// - **Deleted packs.** A pack whose file was deleted behind the store's back (by the budget of
///   a writer in another process, or by hand) reads as misses once a get has to open it: its
///   records leave the index, without a damage report. Gets may still read it through the read
///   handles the store holds.
/// - **Concurrency.** `PackStore` is `Send + Sync`. Gets read with positioned I/O outside every
///   lock, through read handles the writer never uses, and up to 4 gets of one pack read at the
///   same time through different handles (more share the least busy one). On Windows this is
///   what keeps gets from waiting: the I/O manager serialises every read and write on a handle
///   opened without `FILE_FLAG_OVERLAPPED` (`std::fs` never sets it), so a get sharing the
///   writer's handle would wait for its disk write, and gets sharing one handle take turns. Only
///   a get that refreshes pays for its own write; puts are serialised.
/// - **Open files.** The store keeps at most 64 read handles, at most 4 per pack, however many
///   packs it holds; the ones used least recently are closed first, those of the pack being
///   written never. Besides them it holds the `LOCK` file, the writer's handle of the pack being
///   written and, until they finish, the handles of gets in progress. Opening a file can wait
///   for a file system filter such as a virus scanner: on the baseline machine (2026-11-28)
///   every open after a change to the file took 2.5 to 6.6 ms, an open of an unchanged file 25
///   to 100 us. So the writer's thread opens the read
///   handles of each new pack and one more of each full pack it seals, and a get opens a handle
///   only when its pack has fewer than 4 and none is idle. Sealing closes the writer's handle;
///   [`PackStore::flush`] opens the packs it syncs one at a time.
/// - **Determinism** (contract §2.5). Equal sequences of operations give byte-identical files:
///   no clock, no randomness, `BTreeMap` order everywhere.
///
/// Dropping a writable store seals the pack being written and applies the budget. Drop cannot
/// report errors: a pack that cannot be sealed stays unsealed and is scanned on every open.
pub struct PackStore {
    /// The store directory.
    dir: PathBuf,
    /// Size limits; used by writable stores only.
    config: PackConfig,
    /// Index and pack table, locked briefly; never held during disk I/O.
    shared: Mutex<Shared>,
    /// The writing side; `None` for a read-only store. Locked before `shared`, never after it.
    writer: Option<Mutex<Writer>>,
    /// Generation of the current pack: the one being written, else the next one to be created.
    newest_generation: AtomicU64,
    /// Puts waiting for the writer lock; refreshes give way to them.
    waiting_puts: AtomicUsize,
    /// [`PackUsage::hits`].
    hits: AtomicU64,
    /// [`PackUsage::misses`].
    misses: AtomicU64,
    /// [`PackUsage::corrupt`].
    corrupt: AtomicU64,
    /// [`PackUsage::evicted_packs`].
    evicted_packs: AtomicU64,
    /// The locked `LOCK` file of a writable store; dropping it releases the lock.
    _lock: Option<File>,
}

/// Where the newest record of a key lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Loc {
    generation: u32,
    offset: u64,
    len: u32,
}

/// One pack file.
struct Pack {
    /// Whether gets may read the pack: it has records and was neither evicted nor found
    /// deleted. Its read handles are in [`Shared::handles`].
    readable: bool,
    /// Size of the file in bytes.
    bytes: u64,
    /// Key hashes of the pack's records; eviction removes the index entries that still point
    /// into the pack.
    keys: Vec<u64>,
    /// Whether this pack has been reported as damaged.
    reported: bool,
}

#[derive(Default)]
struct Shared {
    /// FNV-1a 64 of the key → newest record.
    index: BTreeMap<u64, Loc>,
    /// Generation → pack, oldest first.
    packs: BTreeMap<u32, Pack>,
    /// Read handles of the packs.
    handles: ReadHandles,
    /// Sum of `packs[..].bytes`.
    total_bytes: u64,
    /// Damage reports not yet taken.
    damaged: Vec<DamagedPack>,
}

/// The read handles of the packs, least recently used first: at most [`READ_HANDLES`] in all
/// and [`HANDLES_PER_PACK`] per pack.
///
/// A get reads through a clone of a handle's `Arc`, so the strong count less one is the number
/// of gets reading through it. Handles leave when there are too many and when their pack is
/// evicted or found deleted; the caller drops them outside the lock, and a get still reading
/// through one closes it when it is done.
#[derive(Default)]
struct ReadHandles(Vec<(u32, Arc<File>)>);

impl ReadHandles {
    /// The handle a get of pack `generation` reads through, which becomes the one used last: an
    /// idle one if there is one, else the least busy one once the pack has
    /// [`HANDLES_PER_PACK`]. `None` tells the get to open a new handle: the pack has none, or
    /// all of its handles are busy and it may have one more.
    fn pick(&mut self, generation: u32) -> Option<Arc<File>> {
        let mut count = 0;
        // Position and number of readers of the least busy handle; ties go to the one used last.
        let mut best: Option<(usize, usize)> = None;
        for (at, (of, file)) in self.0.iter().enumerate() {
            if *of == generation {
                count += 1;
                let readers = Arc::strong_count(file) - 1;
                if best.is_none_or(|(_, fewest)| readers <= fewest) {
                    best = Some((at, readers));
                }
            }
        }
        let (at, readers) = best?;
        if readers > 0 && count < HANDLES_PER_PACK {
            return None;
        }
        let entry = self.0.remove(at);
        let file = Arc::clone(&entry.1);
        self.0.push(entry);
        Some(file)
    }

    /// Adds `file` as the handle of pack `generation` used last. Returns the handles that make
    /// room, for the caller to drop outside the lock: the pack's least recently used one beyond
    /// [`HANDLES_PER_PACK`], then the least recently used ones beyond [`READ_HANDLES`] that do
    /// not belong to pack `keep` (the pack being written).
    #[must_use]
    fn insert(&mut self, generation: u32, file: Arc<File>, keep: Option<u32>) -> Vec<Arc<File>> {
        let mut closed = Vec::new();
        let own = self.0.iter().filter(|(of, _)| *of == generation).count();
        if own >= HANDLES_PER_PACK
            && let Some(at) = self.0.iter().position(|(of, _)| *of == generation)
        {
            closed.push(self.0.remove(at).1);
        }
        self.0.push((generation, file));
        while self.0.len() > READ_HANDLES {
            let Some(at) = self.0.iter().position(|(of, _)| Some(*of) != keep) else {
                break;
            };
            closed.push(self.0.remove(at).1);
        }
        closed
    }

    /// Removes every handle of pack `generation`, for the caller to drop outside the lock.
    #[must_use]
    fn remove(&mut self, generation: u32) -> Vec<Arc<File>> {
        self.0
            .extract_if(.., |(of, _)| *of == generation)
            .map(|(_, file)| file)
            .collect()
    }

    /// Removes `file` (a handle that failed a read), for the caller to drop outside the lock.
    #[must_use]
    fn discard(&mut self, file: &Arc<File>) -> Vec<Arc<File>> {
        self.0
            .extract_if(.., |(_, held)| Arc::ptr_eq(held, file))
            .map(|(_, file)| file)
            .collect()
    }
}

struct Writer {
    /// The pack records are appended to; created on the first write after open or sealing.
    active: Option<Active>,
    /// Generation of the next pack to create.
    next_generation: u64,
    /// Generations of the packs closed since the last flush (sealed, or abandoned after a failed
    /// write): the next flush opens and syncs them. No handle of them stays open.
    unsynced: Vec<u32>,
    /// Scratch buffer of the record being written.
    record: Vec<u8>,
}

struct Active {
    generation: u32,
    /// The writer's handle of the pack, closed with the pack. No get reads through it.
    file: File,
    /// Bytes written so far: the offset of the next record.
    len: u64,
    /// The pack's records in file order, for its index.
    entries: Vec<IndexEntry>,
}

/// What a get read from a pack.
enum Fetched {
    /// The bytes at the record's place, as many as its index entry names.
    Record(Vec<u8>),
    /// The pack ends inside the record: damage.
    Short,
    /// The pack was evicted or deleted since the lookup: a miss, not damage.
    Gone,
}

/// Damage found while opening a pack.
struct Damage {
    detail: String,
    /// Counted in [`PackUsage::corrupt`] (not for unknown versions and operating system errors).
    corrupt: bool,
}

impl Damage {
    fn corrupt(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            corrupt: true,
        }
    }

    fn unreadable(what: &str, error: &io::Error) -> Self {
        Self {
            detail: format!("{what}: {error}"),
            corrupt: false,
        }
    }
}

/// One pack as found by `open`.
struct Loaded {
    /// The handle that read the pack; `None` for packs without readable records.
    file: Option<File>,
    bytes: u64,
    entries: Vec<IndexEntry>,
    damage: Option<Damage>,
}

impl PackStore {
    /// Opens (and creates if needed) the store in `dir` for reading and writing.
    ///
    /// Locks `dir/LOCK` for the lifetime of the store, loads the index of every sealed pack and
    /// scans every unsealed one, then applies the budget (a pack that cannot be deleted now is
    /// tried again after the next put, which reports the error).
    ///
    /// # Errors
    /// [`SaveError::Locked`] if another writer holds the lock, [`SaveError::InvalidConfig`] for
    /// limits the store cannot work with, [`SaveError::Io`] if the directory cannot be created,
    /// locked or listed. Damaged packs are not errors; see [`PackStore::take_damaged_packs`].
    pub fn open(dir: &Path, config: PackConfig) -> Result<Self, SaveError> {
        config.validate()?;
        fs::create_dir_all(dir).map_err(|error| SaveError::io(dir, error))?;
        let lock_path = dir.join(LOCK_FILE);
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|error| SaveError::io(&lock_path, error))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(SaveError::Locked),
            Err(TryLockError::Error(error)) => return Err(SaveError::io(lock_path, error)),
        }
        let store = Self::load(dir, config, Some(lock))?;
        if let Some(writer) = &store.writer {
            // Deliberately ignored: the next put evicts again and reports the error.
            let _ = store.evict(&mut guard(writer));
        }
        Ok(store)
    }

    /// Opens the store in `dir` for reading only, without the lock, e.g. while another process
    /// writes it. The store sees the packs present now; it never writes, refreshes or deletes.
    ///
    /// # Errors
    /// [`SaveError::Io`] if the directory cannot be listed (it must exist).
    pub fn open_read_only(dir: &Path) -> Result<Self, SaveError> {
        Self::load(dir, PackConfig::default(), None)
    }

    /// Reads the newest value stored under `key` (at most [`MAX_KEY_BYTES`], compared verbatim).
    ///
    /// `Ok(None)` is a miss: no record, only a record of another key with the same FNV-1a hash,
    /// a damaged record, or a record in a pack deleted since the lookup. A hit in a pack more
    /// than [`PackConfig::refresh_age`] generations old is written again into the current pack
    /// (writable stores only, skipped while another thread writes); a refresh that fails is not
    /// reported here, the next put meets the same condition and reports it.
    ///
    /// The read goes through a read handle the writer never uses, of its own while at most 4
    /// gets read the same pack (see the concurrency and open-files rules of [`PackStore`]).
    ///
    /// # Errors
    /// [`SaveError::KeyTooLong`]; [`SaveError::Io`] if the operating system fails to open or
    /// read a pack for another reason than its deletion.
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>, SaveError> {
        check_key(key)?;
        let key_hash = hash_bytes(key);
        let Some((loc, handle)) = self.locate(key_hash) else {
            return Ok(self.miss());
        };
        let mut record = match self.fetch(loc, handle)? {
            Fetched::Record(record) => record,
            Fetched::Gone => return Ok(self.miss()),
            Fetched::Short => {
                self.record_damaged(key_hash, loc, "extends beyond the end of its pack");
                return Ok(self.miss());
            }
        };
        let value = match record::parse(&record) {
            Ok(parsed) if record[parsed.key.clone()] == *key => parsed.value,
            // An intact record of another key with the same hash.
            Ok(_) => return Ok(self.miss()),
            Err(what) => {
                self.record_damaged(key_hash, loc, what);
                return Ok(self.miss());
            }
        };
        let len = value.len();
        record.copy_within(value, 0);
        record.truncate(len);
        self.hits.fetch_add(1, Ordering::Relaxed);
        self.refresh(key, &record, key_hash, loc);
        Ok(Some(record))
    }

    /// Stores `value` (at most [`MAX_VALUE_BYTES`]) under `key` (at most [`MAX_KEY_BYTES`]).
    ///
    /// The record is appended to the current pack (sealing it first when the record would make
    /// it larger than [`PackConfig::pack_bytes`]) and is the newest record of `key` from now on.
    /// Then the budget deletes the oldest packs. The record reaches the operating system before
    /// `put` returns; [`PackStore::flush`] makes it durable.
    ///
    /// # Errors
    /// [`SaveError::KeyTooLong`], [`SaveError::ValueTooLong`], [`SaveError::ReadOnly`],
    /// [`SaveError::GenerationsExhausted`]; [`SaveError::Io`] if a pack cannot be created,
    /// written or sealed (the record is not stored and the next put starts a new pack), or if an
    /// old pack cannot be deleted (the record is stored; the deletion is tried again after the
    /// next put).
    pub fn put(&self, key: &[u8], value: &[u8]) -> Result<(), SaveError> {
        check_key(key)?;
        if value.len() > MAX_VALUE_BYTES {
            return Err(SaveError::ValueTooLong { len: value.len() });
        }
        let writer = self.writer.as_ref().ok_or(SaveError::ReadOnly)?;
        self.waiting_puts.fetch_add(1, Ordering::Relaxed);
        let mut writer = guard(writer);
        self.waiting_puts.fetch_sub(1, Ordering::Relaxed);
        self.append(&mut writer, key, value)
    }

    /// Makes every record put so far durable: syncs (`sync_data`) every pack sealed since the
    /// previous flush, opening each for that, and the pack being written. Puts and seals do not
    /// sync. A read-only store has nothing to flush.
    ///
    /// # Errors
    /// [`SaveError::Io`] if the operating system fails to open or sync a pack; a later flush
    /// tries again.
    pub fn flush(&self) -> Result<(), SaveError> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };
        let mut writer = guard(writer);
        while let Some(&generation) = writer.unsynced.last() {
            let path = self.pack_path(generation);
            sync_pack(&path).map_err(|error| SaveError::io(path, error))?;
            writer.unsynced.pop();
        }
        match &writer.active {
            Some(active) => active
                .file
                .sync_data()
                .map_err(|error| SaveError::io(self.pack_path(active.generation), error)),
            None => Ok(()),
        }
    }

    /// The store's counters.
    pub fn usage(&self) -> PackUsage {
        let shared = guard(&self.shared);
        PackUsage {
            packs: u32::try_from(shared.packs.len()).unwrap_or(u32::MAX),
            bytes: shared.total_bytes,
            records: shared.index.len() as u64,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            corrupt: self.corrupt.load(Ordering::Relaxed),
            evicted_packs: self.evicted_packs.load(Ordering::Relaxed),
        }
    }

    /// Takes the reports of packs found damaged or unreadable since the previous call. Each pack
    /// is reported at most once per store, on open or on the first get that meets its damage.
    pub fn take_damaged_packs(&self) -> Vec<DamagedPack> {
        std::mem::take(&mut guard(&self.shared).damaged)
    }

    /// Lists `dir` and loads every pack, oldest first, so that newer records win.
    fn load(dir: &Path, config: PackConfig, lock: Option<File>) -> Result<Self, SaveError> {
        let mut names = BTreeMap::new();
        for entry in fs::read_dir(dir).map_err(|error| SaveError::io(dir, error))? {
            let entry = entry.map_err(|error| SaveError::io(dir, error))?;
            if let Some(generation) = parse_pack_name(&entry.file_name()) {
                names.insert(generation, entry.path());
            }
        }
        let next_generation = names
            .keys()
            .next_back()
            .map_or(1, |&newest| u64::from(newest) + 1);
        let mut shared = Shared::default();
        let mut corrupt = 0;
        for (generation, path) in names {
            let Some(loaded) = load_pack(&path) else {
                continue;
            };
            for entry in &loaded.entries {
                let loc = Loc {
                    generation,
                    offset: entry.offset,
                    len: entry.len,
                };
                shared.index.insert(entry.key_hash, loc);
            }
            let reported = loaded.damage.is_some();
            if let Some(damage) = loaded.damage {
                corrupt += u64::from(damage.corrupt);
                shared.damaged.push(DamagedPack {
                    path,
                    detail: damage.detail,
                });
            }
            shared.total_bytes += loaded.bytes;
            let pack = Pack {
                readable: loaded.file.is_some(),
                bytes: loaded.bytes,
                keys: loaded.entries.iter().map(|entry| entry.key_hash).collect(),
                reported,
            };
            shared.packs.insert(generation, pack);
            if let Some(file) = loaded.file {
                // The handle that read the pack stays as its read handle. Packs load oldest
                // first, so the newest ones keep theirs.
                drop(shared.handles.insert(generation, Arc::new(file), None));
            }
        }
        let writer = lock.is_some().then(|| {
            Mutex::new(Writer {
                active: None,
                next_generation,
                unsynced: Vec::new(),
                record: Vec::new(),
            })
        });
        Ok(Self {
            dir: dir.to_path_buf(),
            config,
            shared: Mutex::new(shared),
            writer,
            newest_generation: AtomicU64::new(next_generation),
            waiting_puts: AtomicUsize::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            corrupt: AtomicU64::new(corrupt),
            evicted_packs: AtomicU64::new(0),
            _lock: lock,
        })
    }

    /// Counts and returns a miss.
    fn miss(&self) -> Option<Vec<u8>> {
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// Generation of the pack being written, whose read handles are never closed to make room.
    /// Between packs it names the next one, which has no handles yet.
    fn writing(&self) -> Option<u32> {
        u32::try_from(self.newest_generation.load(Ordering::Relaxed)).ok()
    }

    /// Finds the newest record of `key_hash` and picks the read handle of its pack to read it
    /// through (`None`: open a new one).
    fn locate(&self, key_hash: u64) -> Option<(Loc, Option<Arc<File>>)> {
        let mut shared = guard(&self.shared);
        let shared = &mut *shared;
        let loc = *shared.index.get(&key_hash)?;
        // Only records put into a pack being written that was found deleted point into an
        // unreadable pack; they read as misses until the budget deletes that pack.
        if !shared
            .packs
            .get(&loc.generation)
            .is_some_and(|pack| pack.readable)
        {
            return None;
        }
        Some((loc, shared.handles.pick(loc.generation)))
    }

    /// Reads the record at `loc` through `handle`, or through a new read handle of its pack,
    /// which the store then keeps for later gets.
    ///
    /// # Errors
    /// [`SaveError::Io`] if the pack cannot be opened or read for another reason than its
    /// deletion.
    fn fetch(&self, loc: Loc, handle: Option<Arc<File>>) -> Result<Fetched, SaveError> {
        let file = match handle {
            Some(file) => file,
            None => match File::open(self.pack_path(loc.generation)) {
                Ok(file) => self.keep_handle(loc.generation, file),
                Err(error) => return self.open_failed(loc.generation, error),
            },
        };
        let mut record = vec![0; loc.len as usize];
        match read_exact_at(&file, &mut record, loc.offset) {
            Ok(()) => Ok(Fetched::Record(record)),
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(Fetched::Short),
            Err(error) => {
                // A new handle may read where this one failed.
                let closed = guard(&self.shared).handles.discard(&file);
                drop(closed);
                Err(SaveError::io(self.pack_path(loc.generation), error))
            }
        }
    }

    /// Adds a read handle a get opened to the pack's handles, unless the pack was evicted or
    /// found deleted meanwhile, and returns it for that get.
    fn keep_handle(&self, generation: u32, file: File) -> Arc<File> {
        let file = Arc::new(file);
        let closed = {
            let mut shared = guard(&self.shared);
            if shared
                .packs
                .get(&generation)
                .is_some_and(|pack| pack.readable)
            {
                shared
                    .handles
                    .insert(generation, Arc::clone(&file), self.writing())
            } else {
                Vec::new()
            }
        };
        // Closed outside the lock.
        drop(closed);
        file
    }

    /// Opens `count` read handles of pack `generation` on the calling (writer's) thread and
    /// adds them to the pack's handles, so that gets need not open them. A file system filter
    /// may make an open after a change to the file wait for milliseconds (see the open-files
    /// rule of [`PackStore`]); here that wait does no harm. A failed open is left to the gets,
    /// which report it.
    fn open_read_handles(&self, generation: u32, count: usize, keep: Option<u32>) {
        let path = self.pack_path(generation);
        let opened: Vec<File> = (0..count).map_while(|_| File::open(&path).ok()).collect();
        let closed: Vec<Arc<File>> = {
            let mut shared = guard(&self.shared);
            let shared = &mut *shared;
            if !shared
                .packs
                .get(&generation)
                .is_some_and(|pack| pack.readable)
            {
                return;
            }
            opened
                .into_iter()
                .flat_map(|file| shared.handles.insert(generation, Arc::new(file), keep))
                .collect()
        };
        // Closed outside the lock.
        drop(closed);
    }

    /// A read handle of pack `generation` could not be opened.
    ///
    /// The pack is gone, a miss and never damage, when the budget evicted it since the lookup
    /// or when its file was deleted behind the store's back. In the second case its records
    /// leave the index now; the pack keeps counting against the budget until the budget deletes
    /// it in its turn (its file already being gone). Every other error is returned.
    fn open_failed(&self, generation: u32, error: io::Error) -> Result<Fetched, SaveError> {
        let handles = {
            let mut shared = guard(&self.shared);
            let shared = &mut *shared;
            let Some(pack) = shared
                .packs
                .get_mut(&generation)
                .filter(|pack| pack.readable)
            else {
                // The budget evicted the pack since the lookup.
                return Ok(Fetched::Gone);
            };
            if error.kind() != io::ErrorKind::NotFound {
                return Err(SaveError::io(self.pack_path(generation), error));
            }
            pack.readable = false;
            for key_hash in std::mem::take(&mut pack.keys) {
                if shared
                    .index
                    .get(&key_hash)
                    .is_some_and(|loc| loc.generation == generation)
                {
                    shared.index.remove(&key_hash);
                }
            }
            shared.handles.remove(generation)
        };
        // Closed outside the lock (or by the gets still reading through them).
        drop(handles);
        Ok(Fetched::Gone)
    }

    /// A record failed validation on a get: drop it from the index and report its pack once.
    fn record_damaged(&self, key_hash: u64, loc: Loc, what: &str) {
        self.corrupt.fetch_add(1, Ordering::Relaxed);
        let path = self.pack_path(loc.generation);
        let mut shared = guard(&self.shared);
        let shared = &mut *shared;
        // Later gets miss without reading it again; the immutable pack keeps the bytes until the
        // budget deletes it.
        if shared.index.get(&key_hash) == Some(&loc) {
            shared.index.remove(&key_hash);
        }
        if let Some(pack) = shared.packs.get_mut(&loc.generation)
            && !pack.reported
        {
            pack.reported = true;
            shared.damaged.push(DamagedPack {
                path,
                detail: format!("record at byte {} {what}", loc.offset),
            });
        }
    }

    /// Writes a hit read from `read` again into the current pack when that pack is old.
    fn refresh(&self, key: &[u8], value: &[u8], key_hash: u64, read: Loc) {
        let Some(writer) = &self.writer else {
            return;
        };
        let age = self
            .newest_generation
            .load(Ordering::Relaxed)
            .saturating_sub(u64::from(read.generation));
        if age <= u64::from(self.config.refresh_age) {
            return;
        }
        // A get never waits for another thread's write, and refreshes give way to puts, which
        // would otherwise starve behind readers that hit old packs: while a put waits or the
        // writer is busy, the refresh is skipped and the next hit of the key tries again.
        // Without contention it always runs, so single-threaded sequences stay deterministic.
        if self.waiting_puts.load(Ordering::Relaxed) > 0 {
            return;
        }
        let mut writer = match writer.try_lock() {
            Ok(writer) => writer,
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        // Only the newest record of the key moves: a put or an eviction since the read wins.
        let still_newest = guard(&self.shared).index.get(&key_hash) == Some(&read);
        if still_newest {
            // Deliberately ignored: the value was read, and the next put meets the same condition
            // and reports it.
            let _ = self.append(&mut writer, key, value);
        }
    }

    /// Appends one record, indexes it and applies the budget.
    fn append(&self, writer: &mut Writer, key: &[u8], value: &[u8]) -> Result<(), SaveError> {
        let mut record = std::mem::take(&mut writer.record);
        record.clear();
        let key_hash = record::encode(key, value, &mut record);
        let written = self.write_record(writer, key_hash, &record);
        writer.record = record;
        written?;
        self.evict(writer)
    }

    /// Appends an encoded record to the current pack, sealing the full pack and starting a new
    /// one first when needed, and makes it the key's newest record.
    fn write_record(
        &self,
        writer: &mut Writer,
        key_hash: u64,
        record: &[u8],
    ) -> Result<(), SaveError> {
        let len = u32::try_from(record.len()).expect("records are smaller than 4 GiB");
        if let Some(active) = &writer.active {
            let entries = active.entries.len() as u64 + 1;
            let sealed_len =
                active.len + u64::from(len) + entries * ENTRY_BYTES as u64 + FOOTER_BYTES as u64;
            if !active.entries.is_empty() && sealed_len > self.config.pack_bytes {
                let sealed = active.generation;
                self.seal(writer)?;
                // The first open after the seal is the one a file system filter may delay
                // (see the open-files rule of [`PackStore`]): it happens here, not in a get.
                self.open_read_handles(sealed, 1, None);
            }
        }
        if writer.active.is_none() {
            self.create_pack(writer)?;
        }
        let active = writer
            .active
            .as_mut()
            .expect("create_pack leaves a pack to write");
        let (generation, offset) = (active.generation, active.len);
        if let Err(error) = write_all_at(&active.file, record, offset) {
            // The bytes after a failed write are unknown: the pack is closed as it is, a later
            // open scans it up to the damage, and the next put starts a new pack.
            self.close_active(writer, None);
            return Err(SaveError::io(self.pack_path(generation), error));
        }
        active.len += u64::from(len);
        active.entries.push(IndexEntry {
            key_hash,
            offset,
            len,
        });
        let mut shared = guard(&self.shared);
        let shared = &mut *shared;
        let loc = Loc {
            generation,
            offset,
            len,
        };
        shared.index.insert(key_hash, loc);
        if let Some(pack) = shared.packs.get_mut(&generation) {
            pack.bytes += u64::from(len);
            pack.keys.push(key_hash);
        }
        shared.total_bytes += u64::from(len);
        Ok(())
    }

    /// Seals the current pack: appends its index and its footer. Sealing does not sync; a later
    /// [`PackStore::flush`] does.
    fn seal(&self, writer: &mut Writer) -> Result<(), SaveError> {
        let Some(active) = &writer.active else {
            return Ok(());
        };
        let mut tail = Vec::new();
        index::encode(&active.entries, active.len, &mut tail);
        let written = write_all_at(&active.file, &tail, active.len);
        let generation = active.generation;
        let appended = written.as_ref().ok().map(|()| tail.len() as u64);
        self.close_active(writer, appended);
        written.map_err(|error| SaveError::io(self.pack_path(generation), error))
    }

    /// Stops writing the current pack. `appended` is what was written after its last record, or
    /// `None` when a write failed and the size has to be asked from the file system.
    fn close_active(&self, writer: &mut Writer, appended: Option<u64>) {
        let Some(active) = writer.active.take() else {
            return;
        };
        let bytes = match appended {
            Some(extra) => active.len + extra,
            None => active
                .file
                .metadata()
                .map_or(active.len, |metadata| metadata.len()),
        };
        // The writer's handle closes with the pack; a flush opens the pack again to sync it.
        drop(active.file);
        self.newest_generation
            .store(writer.next_generation, Ordering::Relaxed);
        {
            let mut shared = guard(&self.shared);
            let shared = &mut *shared;
            if let Some(pack) = shared.packs.get_mut(&active.generation) {
                shared.total_bytes = shared.total_bytes - pack.bytes + bytes;
                pack.bytes = bytes;
            }
        }
        writer.unsynced.push(active.generation);
    }

    /// Creates the next pack and writes its header.
    fn create_pack(&self, writer: &mut Writer) -> Result<(), SaveError> {
        let generation =
            u32::try_from(writer.next_generation).map_err(|_| SaveError::GenerationsExhausted {
                dir: self.dir.clone(),
            })?;
        // A failed creation uses the name up as well: names are never reused.
        writer.next_generation += 1;
        let path = self.pack_path(generation);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| SaveError::io(&path, error))?;
        let written = write_all_at(&file, &record::header(), 0);
        let pack = match &written {
            // Gets read through read handles of their own, never through this one.
            Ok(()) => Pack {
                readable: true,
                bytes: HEADER_BYTES,
                keys: Vec::new(),
                reported: false,
            },
            // A torn header: a pack without records, deleted by the budget in its turn.
            Err(_) => Pack {
                readable: false,
                bytes: file.metadata().map_or(0, |metadata| metadata.len()),
                keys: Vec::new(),
                reported: false,
            },
        };
        {
            let mut shared = guard(&self.shared);
            shared.total_bytes += pack.bytes;
            shared.packs.insert(generation, pack);
        }
        written.map_err(|error| SaveError::io(&path, error))?;
        // Opened while the pack is a header only; each later open would follow a change.
        self.open_read_handles(generation, HANDLES_PER_PACK, Some(generation));
        writer.active = Some(Active {
            generation,
            file,
            len: HEADER_BYTES,
            entries: Vec::new(),
        });
        self.newest_generation
            .store(u64::from(generation), Ordering::Relaxed);
        Ok(())
    }

    /// Deletes the oldest packs other than the one being written while the summed size exceeds
    /// the budget. A pack whose file cannot be deleted loses its records at once but keeps
    /// counting until a later pass deletes it; the first such error is returned.
    fn evict(&self, writer: &mut Writer) -> Result<(), SaveError> {
        let active = writer.active.as_ref().map(|active| active.generation);
        let mut failed: Vec<u32> = Vec::new();
        let mut first_error = None;
        loop {
            let (victim, handles) = {
                let mut shared = guard(&self.shared);
                let shared = &mut *shared;
                if shared.total_bytes <= self.config.budget_bytes {
                    break;
                }
                let Some((&generation, pack)) = shared.packs.iter_mut().find(|(generation, _)| {
                    Some(**generation) != active && !failed.contains(*generation)
                }) else {
                    break;
                };
                // The records stop being readable now, whether or not the file goes away. Gets
                // already reading the pack keep their handle until they are done and finish
                // normally.
                pack.readable = false;
                for key_hash in std::mem::take(&mut pack.keys) {
                    if shared
                        .index
                        .get(&key_hash)
                        .is_some_and(|loc| loc.generation == generation)
                    {
                        shared.index.remove(&key_hash);
                    }
                }
                (generation, shared.handles.remove(generation))
            };
            // Closing the read handles first also frees the pack's space at once where the file
            // system only deletes files that nobody holds open. A deleted pack needs no sync.
            drop(handles);
            writer.unsynced.retain(|&generation| generation != victim);
            let path = self.pack_path(victim);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    failed.push(victim);
                    first_error.get_or_insert(SaveError::io(path, error));
                    continue;
                }
            }
            let mut shared = guard(&self.shared);
            if let Some(pack) = shared.packs.remove(&victim) {
                shared.total_bytes -= pack.bytes;
            }
            self.evicted_packs.fetch_add(1, Ordering::Relaxed);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Path of the pack of `generation`.
    fn pack_path(&self, generation: u32) -> PathBuf {
        self.dir.join(pack_name(generation))
    }
}

impl Drop for PackStore {
    fn drop(&mut self) {
        let Some(writer) = &self.writer else {
            return;
        };
        let mut writer = guard(writer);
        // Errors cannot be reported from drop: a pack that cannot be sealed stays unsealed and is
        // scanned on every open; a pack that cannot be deleted is deleted by a later writer.
        if writer.active.is_some() && self.seal(&mut writer).is_ok() {
            let _ = self.evict(&mut writer);
        }
    }
}

impl fmt::Debug for PackStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackStore")
            .field("dir", &self.dir)
            .field("writable", &self.writer.is_some())
            .field("usage", &self.usage())
            .finish_non_exhaustive()
    }
}

/// Locks `mutex`. The guarded state stays consistent at every panic point (the index only ever
/// points at complete records), so a poisoned lock is used as it is.
fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn check_key(key: &[u8]) -> Result<(), SaveError> {
    if key.len() > MAX_KEY_BYTES {
        return Err(SaveError::KeyTooLong { len: key.len() });
    }
    Ok(())
}

/// File name of the pack of `generation`.
fn pack_name(generation: u32) -> String {
    format!("pack-{generation:010}.cpk")
}

/// The generation of a pack file name: `pack-`, exactly ten decimal digits, `.cpk`.
fn parse_pack_name(name: &OsStr) -> Option<u32> {
    let digits = name.to_str()?.strip_prefix("pack-")?.strip_suffix(".cpk")?;
    if digits.len() != 10 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    u32::try_from(digits.parse::<u64>().ok()?).ok()
}

/// Opens one pack and finds its records. `None` if the file vanished since `dir` was listed.
fn load_pack(path: &Path) -> Option<Loaded> {
    let unreadable = |bytes: u64, damage: Damage| Loaded {
        file: None,
        bytes,
        entries: Vec::new(),
        damage: Some(damage),
    };
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            let bytes = fs::metadata(path).map_or(0, |metadata| metadata.len());
            return Some(unreadable(
                bytes,
                Damage::unreadable("cannot be opened", &error),
            ));
        }
    };
    let bytes = match file.metadata() {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            return Some(unreadable(
                0,
                Damage::unreadable("cannot be inspected", &error),
            ));
        }
    };
    let (entries, damage) = match find_records(&file, bytes) {
        Ok(found) => found,
        Err(error) => (
            Vec::new(),
            Some(Damage::unreadable("cannot be read", &error)),
        ),
    };
    let file = (!entries.is_empty()).then_some(file);
    Some(Loaded {
        file,
        bytes,
        entries,
        damage,
    })
}

/// Syncs a closed pack through a new handle: the operating system flushes the cached data of a
/// file whichever handle wrote it. Windows needs write access for that (`FlushFileBuffers`). A
/// pack that no longer exists needs no sync.
fn sync_pack(path: &Path) -> io::Result<()> {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => file.sync_data(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The records of a pack of `len` bytes: from the index of a sealed pack, by a scan otherwise.
fn find_records(file: &File, len: u64) -> io::Result<(Vec<IndexEntry>, Option<Damage>)> {
    if len < HEADER_BYTES {
        return Ok((
            Vec::new(),
            Some(Damage::corrupt("is shorter than a pack header")),
        ));
    }
    let mut header = [0; HEADER_BYTES as usize];
    read_exact_at(file, &mut header, 0)?;
    if let Err(problem) = record::check_header(&header) {
        let damage = Damage {
            detail: problem.detail,
            corrupt: problem.corrupt,
        };
        return Ok((Vec::new(), Some(damage)));
    }
    if len >= HEADER_BYTES + FOOTER_BYTES as u64 {
        let mut tail = [0; FOOTER_BYTES];
        read_exact_at(file, &mut tail, len - FOOTER_BYTES as u64)?;
        if let Some(footer) = index::parse_footer(&tail, len) {
            let mut raw = vec![0; footer.index_bytes()];
            read_exact_at(file, &mut raw, footer.index_offset)?;
            return Ok(match index::parse_index(&raw, &footer) {
                Ok(entries) => (entries, None),
                // None of the records is trusted: corrupt = miss (STREAMING.md R11).
                Err(what) => (Vec::new(), Some(Damage::corrupt(what))),
            });
        }
    }
    Ok(scan(file, len))
}

/// Reads the records of an unsealed pack of `len` bytes from the front, up to the first record
/// whose length or hash is bad.
fn scan(file: &File, len: u64) -> (Vec<IndexEntry>, Option<Damage>) {
    let mut entries = Vec::new();
    let mut reader = BufReader::with_capacity(SCAN_BUFFER_BYTES, file);
    let mut pos = HEADER_BYTES;
    if let Err(error) = reader.seek(SeekFrom::Start(pos)) {
        return (
            entries,
            Some(Damage::unreadable("cannot be scanned", &error)),
        );
    }
    let stop = |pos: u64, what: &str| {
        Damage::corrupt(format!(
            "record at byte {pos} {what}; the last {} bytes are ignored",
            len - pos
        ))
    };
    let mut record = Vec::new();
    while pos < len {
        let remaining = len - pos;
        if remaining < RECORD_OVERHEAD as u64 {
            return (entries, Some(stop(pos, "is cut off")));
        }
        let mut head = [0; HEAD_BYTES];
        if let Err(error) = reader.read_exact(&mut head) {
            return (
                entries,
                Some(Damage::unreadable("cannot be scanned", &error)),
            );
        }
        let record_len = match record::parse_head(&head) {
            Ok(parsed) => parsed.record_len(),
            Err(what) => return (entries, Some(stop(pos, what))),
        };
        if record_len as u64 > remaining {
            return (entries, Some(stop(pos, "is cut off")));
        }
        record.clear();
        record.extend_from_slice(&head);
        record.resize(record_len, 0);
        if let Err(error) = reader.read_exact(&mut record[HEAD_BYTES..]) {
            return (
                entries,
                Some(Damage::unreadable("cannot be scanned", &error)),
            );
        }
        let key = match record::parse(&record) {
            Ok(parsed) => parsed.key,
            Err(what) => return (entries, Some(stop(pos, what))),
        };
        entries.push(IndexEntry {
            key_hash: hash_bytes(&record[key]),
            offset: pos,
            len: u32::try_from(record_len).expect("records are smaller than 4 GiB"),
        });
        pos += record_len as u64;
    }
    (entries, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory under the system temp directory, removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("cp-save-unit-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl PackStore {
        fn generation_of(&self, key: &[u8]) -> Option<u32> {
            let shared = guard(&self.shared);
            shared.index.get(&hash_bytes(key)).map(|loc| loc.generation)
        }

        fn newest(&self) -> u64 {
            self.newest_generation.load(Ordering::Relaxed)
        }

        /// Operating-system identities of the read handles of pack `generation`, least recently
        /// used first.
        fn handles_of(&self, generation: u32) -> Vec<usize> {
            let shared = guard(&self.shared);
            shared
                .handles
                .0
                .iter()
                .filter(|(of, _)| *of == generation)
                .map(|(_, file)| handle_id(file))
                .collect()
        }

        /// Packs of all read handles, least recently used first.
        fn handle_generations(&self) -> Vec<u32> {
            let shared = guard(&self.shared);
            shared.handles.0.iter().map(|(of, _)| *of).collect()
        }

        /// Picks a read handle of pack `generation` as a get does and holds it, as the get does
        /// while it reads.
        fn hold(&self, generation: u32) -> Option<Arc<File>> {
            guard(&self.shared).handles.pick(generation)
        }

        /// The writer's handle of the pack being written.
        fn writer_handle(&self) -> usize {
            let writer = guard(self.writer.as_ref().expect("a writable store"));
            handle_id(&writer.active.as_ref().expect("a pack being written").file)
        }
    }

    /// The most read handles any one pack has among `generations`.
    fn most_per_pack(generations: &[u32]) -> usize {
        let mut counts = BTreeMap::new();
        for &generation in generations {
            *counts.entry(generation).or_insert(0) += 1;
        }
        counts.into_values().max().unwrap_or(0)
    }

    /// The operating system's identity of an open handle: two handles open at the same time
    /// have different ones.
    #[cfg(windows)]
    fn handle_id(file: &File) -> usize {
        use std::os::windows::io::AsRawHandle;
        file.as_raw_handle() as usize
    }

    /// The operating system's identity of an open handle: two handles open at the same time
    /// have different ones.
    #[cfg(unix)]
    fn handle_id(file: &File) -> usize {
        use std::os::unix::io::AsRawFd;
        file.as_raw_fd() as usize
    }

    /// Packs of one record of [`ONE_PACK_VALUE`] bytes each, without refresh.
    const ONE_RECORD_PER_PACK: PackConfig = PackConfig {
        budget_bytes: 1 << 30,
        pack_bytes: PackConfig::MIN_PACK_BYTES,
        refresh_age: u32::MAX,
    };

    /// A value whose record (3,022 bytes under a 4-byte key) fills a pack of the smallest size:
    /// a second record would make the pack larger than 4 KiB.
    const ONE_PACK_VALUE: [u8; 3_000] = [7; 3_000];

    #[test]
    fn gets_never_read_through_the_writers_handle_and_spread_over_four() {
        let dir = TempDir::new("own-handles");
        let store = PackStore::open(&dir.0, PackConfig::default()).unwrap();
        store.put(b"key", b"value").unwrap();
        let generation = store.generation_of(b"key").unwrap();
        let writer_handle = store.writer_handle();
        // Creating the pack opened its read handles; none of them is the writer's.
        let readers = store.handles_of(generation);
        assert_eq!(readers.len(), HANDLES_PER_PACK);
        assert!(
            !readers.contains(&writer_handle),
            "a read handle is the writer's"
        );
        assert_eq!(store.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
        // Gets in progress at the same time (held here) read through different handles.
        let held: Vec<Arc<File>> = (0..HANDLES_PER_PACK)
            .map(|_| store.hold(generation).expect("an idle handle"))
            .collect();
        let mut ids: Vec<usize> = held.iter().map(|file| handle_id(file)).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), HANDLES_PER_PACK, "two gets share a handle");
        // A fifth get shares the least busy handle instead of opening one: the pack being
        // written changes, and an open after a change may wait for a file system filter.
        assert_eq!(store.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.handles_of(generation).len(), HANDLES_PER_PACK);
        let shared = store.hold(generation).expect("a busy handle to share");
        assert!(ids.contains(&handle_id(&shared)));
        drop(shared);
        // A get that is done frees its handle: the only idle one, so the next get takes it.
        let mut held = held;
        let done = held.swap_remove(1);
        let freed = handle_id(&done);
        drop(done);
        assert_eq!(
            store.hold(generation).map(|file| handle_id(&file)),
            Some(freed)
        );
        drop(held);
        // The writer still writes through its own handle.
        store.put(b"other", b"more").unwrap();
        assert_eq!(store.writer_handle(), writer_handle);
        assert_eq!(store.get(b"other").unwrap().as_deref(), Some(&b"more"[..]));
    }

    #[test]
    fn a_loaded_pack_gets_more_read_handles_while_its_gets_overlap() {
        let dir = TempDir::new("overlap");
        let store = PackStore::open(&dir.0, PackConfig::default()).unwrap();
        store.put(b"key", b"value").unwrap();
        drop(store);
        // A reopened store holds the handle that read the pack.
        let store = PackStore::open_read_only(&dir.0).unwrap();
        assert_eq!(store.handles_of(1).len(), 1);
        let mut held = vec![store.hold(1).expect("the idle handle")];
        // While it is busy, each further get opens one more handle, up to four.
        for count in 2..=HANDLES_PER_PACK {
            assert!(store.hold(1).is_none(), "an idle handle with {count} gets");
            assert_eq!(store.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
            assert_eq!(store.handles_of(1).len(), count);
            held.push(store.hold(1).expect("the handle that get opened"));
        }
        let mut ids: Vec<usize> = held.iter().map(|file| handle_id(file)).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), HANDLES_PER_PACK);
        // Beyond four, gets share.
        assert_eq!(store.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.handles_of(1).len(), HANDLES_PER_PACK);
    }

    #[test]
    fn read_handles_are_bounded_and_follow_the_packs() {
        let dir = TempDir::new("bounded");
        let packs = READ_HANDLES as u32 + 8;
        let check = |store: &PackStore| {
            let generations = store.handle_generations();
            assert!(generations.len() <= READ_HANDLES, "{generations:?}");
            assert!(most_per_pack(&generations) <= HANDLES_PER_PACK);
            assert!(generations.iter().all(|generation| {
                guard(&store.shared)
                    .packs
                    .get(generation)
                    .is_some_and(|pack| pack.readable)
            }));
            generations
        };
        let store = PackStore::open(&dir.0, ONE_RECORD_PER_PACK).unwrap();
        for i in 0..packs {
            store.put(&i.to_le_bytes(), &ONE_PACK_VALUE).unwrap();
        }
        assert_eq!(store.newest(), u64::from(packs));
        // The pack being written keeps all its read handles; sealed packs are remembered for the
        // flush by generation, without a handle.
        let generations = check(&store);
        assert_eq!(generations.len(), READ_HANDLES);
        assert_eq!(
            generations.iter().filter(|&&of| of == packs).count(),
            HANDLES_PER_PACK
        );
        assert_eq!(
            guard(store.writer.as_ref().unwrap()).unsynced,
            (1..packs).collect::<Vec<_>>()
        );
        for i in 0..packs {
            assert!(store.get(&i.to_le_bytes()).unwrap().is_some(), "key {i}");
            check(&store);
        }
        assert_eq!(
            check(&store).iter().filter(|&&of| of == packs).count(),
            HANDLES_PER_PACK
        );
        // A flush syncs the sealed packs through handles it closes again.
        store.flush().unwrap();
        assert!(guard(store.writer.as_ref().unwrap()).unsynced.is_empty());
        check(&store);
        drop(store);

        // A reopened store keeps the handles that read the newest packs, one each.
        let store = PackStore::open(&dir.0, ONE_RECORD_PER_PACK).unwrap();
        let newest: Vec<u32> = (packs - READ_HANDLES as u32 + 1..=packs).collect();
        assert_eq!(check(&store), newest);
        // Reading the oldest pack opens it and closes the handle used least recently.
        assert!(store.get(&0_u32.to_le_bytes()).unwrap().is_some());
        let mut expected = newest[1..].to_vec();
        expected.push(1);
        assert_eq!(check(&store), expected);
        drop(store);

        // Eviction closes the handles of the packs it deletes: a budget of ten packs.
        let small = PackConfig {
            budget_bytes: 8 * PackConfig::MIN_PACK_BYTES,
            ..ONE_RECORD_PER_PACK
        };
        let store = PackStore::open(&dir.0, small).unwrap();
        assert_eq!(store.usage().packs, 10);
        assert_eq!(check(&store), (packs - 9..=packs).collect::<Vec<_>>());
        assert_eq!(store.get(&0_u32.to_le_bytes()).unwrap(), None);
        assert!(store.get(&(packs - 1).to_le_bytes()).unwrap().is_some());
    }

    #[test]
    fn a_get_that_meets_an_eviction_before_opening_the_pack_is_a_miss() {
        let dir = TempDir::new("race");
        // A budget of five packs.
        let config = PackConfig {
            budget_bytes: 16 << 10,
            ..ONE_RECORD_PER_PACK
        };
        let store = PackStore::open(&dir.0, config).unwrap();
        for i in 0..5_u32 {
            store.put(&i.to_le_bytes(), &ONE_PACK_VALUE).unwrap();
        }
        assert_eq!(store.usage().evicted_packs, 0);
        // A get of key 0 has found its record in pack 1, whose handles had to make room for
        // others ...
        drop(guard(&store.shared).handles.remove(1));
        let (loc, handle) = store.locate(hash_bytes(&0_u32.to_le_bytes())).unwrap();
        assert_eq!(loc.generation, 1);
        assert!(handle.is_none());
        // ... when a put makes the budget delete pack 1.
        store.put(&5_u32.to_le_bytes(), &ONE_PACK_VALUE).unwrap();
        assert_eq!(store.usage().evicted_packs, 1);
        assert!(!dir.0.join(pack_name(1)).exists());
        // Its open fails: a miss, neither an error nor damage.
        assert!(matches!(store.fetch(loc, None), Ok(Fetched::Gone)));
        assert_eq!(store.get(&0_u32.to_le_bytes()).unwrap(), None);
        assert_eq!(store.usage().corrupt, 0);
        assert!(store.take_damaged_packs().is_empty());

        // A get reading pack 2 while the budget deletes it finishes through its handle, which
        // closes when the get is done.
        let busy = store.hold(2).expect("a read handle of pack 2");
        store.put(&6_u32.to_le_bytes(), &ONE_PACK_VALUE).unwrap();
        assert_eq!(store.usage().evicted_packs, 2);
        assert!(!dir.0.join(pack_name(2)).exists());
        assert!(store.handles_of(2).is_empty());
        let mut head = [0; 4];
        read_exact_at(&busy, &mut head, HEADER_BYTES).unwrap();
        assert_eq!(&head, b"CPR1");
        assert_eq!(Arc::strong_count(&busy), 1, "only the get holds it");
    }

    #[test]
    fn a_hit_is_refreshed_only_when_its_pack_is_more_than_refresh_age_generations_old() {
        let dir = TempDir::new("refresh");
        let config = PackConfig {
            budget_bytes: 1 << 30,
            pack_bytes: 4 << 10,
            refresh_age: 4,
        };
        let store = PackStore::open(&dir.0, config).unwrap();
        store.put(b"hot", b"value").unwrap();
        assert_eq!(store.generation_of(b"hot"), Some(1));
        let mut filler = 0_u32;
        let mut fill_until = |store: &PackStore, generation: u64| {
            while store.newest() < generation {
                store.put(&filler.to_le_bytes(), &[0; 1000]).unwrap();
                filler += 1;
            }
        };
        // Current pack 5: the hit is 4 generations old, not more.
        fill_until(&store, 5);
        assert_eq!(store.get(b"hot").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.generation_of(b"hot"), Some(1));
        // Current pack 6: 5 generations old, so the hit moves into the current pack.
        fill_until(&store, 6);
        let bytes = store.usage().bytes;
        assert_eq!(store.get(b"hot").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.generation_of(b"hot"), Some(6));
        assert_eq!(
            store.usage().bytes,
            bytes + (RECORD_OVERHEAD + 3 + 5) as u64
        );
        // A hit in the current pack writes nothing.
        let bytes = store.usage().bytes;
        assert_eq!(store.get(b"hot").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.usage().bytes, bytes);
        // After a reopen the next pack (7) is current: the copy in 6 is young, nothing moves.
        drop(store);
        let store = PackStore::open(&dir.0, config).unwrap();
        assert_eq!(store.newest(), 7);
        assert_eq!(store.get(b"hot").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.generation_of(b"hot"), Some(6));
        // Read-only stores never refresh.
        drop(store);
        let store = PackStore::open_read_only(&dir.0).unwrap();
        assert_eq!(store.newest(), 7);
        let usage = store.usage();
        assert_eq!(
            store.get(&0_u32.to_le_bytes()).unwrap().map(|v| v.len()),
            Some(1000)
        );
        assert_eq!(store.generation_of(&0_u32.to_le_bytes()), Some(1));
        assert_eq!(store.usage().bytes, usage.bytes);
    }

    #[test]
    fn refreshes_give_way_to_waiting_puts_and_a_busy_writer() {
        let dir = TempDir::new("yield");
        let config = PackConfig {
            budget_bytes: 1 << 30,
            pack_bytes: 4 << 10,
            refresh_age: 0,
        };
        let store = PackStore::open(&dir.0, config).unwrap();
        store.put(b"old", b"value").unwrap();
        let mut filler = 0_u32;
        while store.newest() < 3 {
            store.put(&filler.to_le_bytes(), &[0; 1000]).unwrap();
            filler += 1;
        }
        // A put waits for the writer: the hit is returned but not written again.
        store.waiting_puts.store(1, Ordering::Relaxed);
        assert_eq!(store.get(b"old").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.generation_of(b"old"), Some(1));
        store.waiting_puts.store(0, Ordering::Relaxed);
        // The writer is busy (this thread holds it): skipped as well, without waiting.
        {
            let _busy = guard(store.writer.as_ref().unwrap());
            assert_eq!(store.get(b"old").unwrap().as_deref(), Some(&b"value"[..]));
        }
        assert_eq!(store.generation_of(b"old"), Some(1));
        // Free again: the hit moves into the current pack.
        assert_eq!(store.get(b"old").unwrap().as_deref(), Some(&b"value"[..]));
        assert_eq!(store.generation_of(b"old"), Some(3));
    }

    #[test]
    fn flush_syncs_the_packs_sealed_since_the_last_flush() {
        let dir = TempDir::new("flush");
        let unsynced = |store: &PackStore| -> Vec<u32> {
            guard(store.writer.as_ref().unwrap()).unsynced.clone()
        };
        let config = PackConfig {
            budget_bytes: 1 << 30,
            pack_bytes: 4 << 10,
            refresh_age: 4,
        };
        let store = PackStore::open(&dir.0.join("large"), config).unwrap();
        for i in 0..20_u32 {
            store.put(&i.to_le_bytes(), &[1; 1000]).unwrap();
        }
        // Three records per pack: packs 1 to 6 are sealed, 7 is being written.
        assert_eq!(store.newest(), 7);
        assert_eq!(unsynced(&store), [1, 2, 3, 4, 5, 6]);
        store.flush().unwrap();
        assert!(unsynced(&store).is_empty());
        store.put(b"more", &[2; 1000]).unwrap();
        store.put(b"again", &[3; 1000]).unwrap();
        assert_eq!(unsynced(&store), [7]);

        // Evicted packs leave the list unsynced.
        let small = PackStore::open(
            &dir.0.join("small"),
            PackConfig {
                budget_bytes: 8 << 10,
                ..config
            },
        )
        .unwrap();
        for i in 0..20_u32 {
            small.put(&i.to_le_bytes(), &[1; 1000]).unwrap();
        }
        assert!(small.usage().evicted_packs >= 4);
        let left = unsynced(&small);
        let shared = guard(&small.shared);
        assert!(!left.is_empty());
        assert!(
            left.iter()
                .all(|generation| shared.packs.contains_key(generation))
        );
    }

    #[test]
    fn pack_names_parse_exactly() {
        let parse = |name: &str| parse_pack_name(OsStr::new(name));
        assert_eq!(parse("pack-0000000001.cpk"), Some(1));
        assert_eq!(parse(&pack_name(1)), Some(1));
        assert_eq!(pack_name(42), "pack-0000000042.cpk");
        assert_eq!(parse("pack-4294967295.cpk"), Some(u32::MAX));
        assert_eq!(pack_name(u32::MAX), "pack-4294967295.cpk");
        for bad in [
            "pack-4294967296.cpk",
            "pack-1.cpk",
            "pack-00000000001.cpk",
            "pack-000000000a.cpk",
            "pack-+000000001.cpk",
            "pack-0000000001.cpk.tmp",
            "Pack-0000000001.cpk",
            "pack-0000000001.CPK",
            "LOCK",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn invalid_configurations_are_rejected() {
        let dir = TempDir::new("config");
        for config in [
            PackConfig {
                pack_bytes: PackConfig::MIN_PACK_BYTES - 1,
                ..PackConfig::default()
            },
            PackConfig {
                budget_bytes: 8 << 10,
                pack_bytes: 16 << 10,
                refresh_age: 4,
            },
        ] {
            assert!(
                matches!(
                    PackStore::open(&dir.0, config),
                    Err(SaveError::InvalidConfig(_))
                ),
                "{config:?}"
            );
        }
        let smallest = PackConfig {
            budget_bytes: PackConfig::MIN_PACK_BYTES,
            pack_bytes: PackConfig::MIN_PACK_BYTES,
            refresh_age: 0,
        };
        assert!(PackStore::open(&dir.0, smallest).is_ok());
    }
}
