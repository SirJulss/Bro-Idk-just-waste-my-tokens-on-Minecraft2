//! Integration tests of the pack store: the WP-C list of `docs/STREAMING.md` §10.1 for §7.9.
//!
//! Every test works in its own directory under `std::env::temp_dir()` and removes it at the end.
//! The round-trip, budget, truncation, flip, concurrency and open-file tests print what they
//! measured (run with `--nocapture`); timings taken while other builds run on the machine are
//! not reliable.

// The measurements are reported on stdout.
#![allow(clippy::print_stdout)]

use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cp_core::hash::{Rng, hash_bytes, hash_combine};
use cp_save::{
    MAX_KEY_BYTES, MAX_VALUE_BYTES, PACK_FORMAT_VERSION, PACK_NAMESPACE, PackConfig, PackStore,
    PackUsage, SaveError,
};

/// Name of the first pack of a fresh store.
const FIRST_PACK: &str = "pack-0000000001.cpk";
/// Layout sizes of STREAMING.md §7.9, in bytes.
const HEADER_BYTES: usize = 16;
const RECORD_OVERHEAD: usize = 18;
const ENTRY_BYTES: usize = 20;
const FOOTER_BYTES: usize = 24;

/// A fresh directory under the system temp directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cp-save-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create the test directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// A subdirectory, created if needed.
    fn sub(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).expect("create a test subdirectory");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn config(budget_bytes: u64, pack_bytes: u64, refresh_age: u32) -> PackConfig {
    PackConfig {
        budget_bytes,
        pack_bytes,
        refresh_age,
    }
}

/// `len` deterministic bytes of the stream `seed`.
fn bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    let mut word = 0;
    while out.len() < len {
        out.extend_from_slice(&hash_combine(seed, word).to_le_bytes());
        word += 1;
    }
    out.truncate(len);
    out
}

/// Names of the pack files in `dir`, sorted.
fn pack_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("list the store directory")
        .map(|entry| {
            let name = entry.expect("a directory entry").file_name();
            name.into_string().expect("a UTF-8 file name")
        })
        .filter(|name| name.starts_with("pack-"))
        .collect();
    names.sort();
    names
}

/// The record of `key` and `value`, written out by hand from the layout of STREAMING.md §7.9.
fn record_bytes(key: &[u8], value: &[u8]) -> Vec<u8> {
    let mut record = b"CPR1".to_vec();
    record.extend_from_slice(&u16::try_from(key.len()).expect("a short key").to_le_bytes());
    record.extend_from_slice(&u32::try_from(value.len()).expect("a value").to_le_bytes());
    record.extend_from_slice(key);
    record.extend_from_slice(value);
    record.extend_from_slice(&hash_bytes(&[key, value].concat()).to_le_bytes());
    record
}

/// A pack header, written out by hand.
fn header_bytes() -> Vec<u8> {
    let mut header = b"CPPACK01".to_vec();
    header.extend_from_slice(&1_u32.to_le_bytes());
    header.extend_from_slice(b"MESH");
    header
}

/// Records with keys of 1 to 64 bytes and values of 0 to 199 bytes.
fn test_records(count: u64) -> Vec<(Vec<u8>, Vec<u8>)> {
    (0..count)
        .map(|i| {
            let key = bytes(0x4B45_5900 + i, 1 + (i as usize * 13) % 64);
            let value = bytes(0x5641_4C00 + i, (i as usize * 37) % 200);
            (key, value)
        })
        .collect()
}

/// Byte ranges of `records` in a pack that holds exactly them, in order.
fn record_ranges(records: &[(Vec<u8>, Vec<u8>)]) -> Vec<Range<usize>> {
    let mut start = HEADER_BYTES;
    records
        .iter()
        .map(|(key, value)| {
            let range = start..start + RECORD_OVERHEAD + key.len() + value.len();
            start = range.end;
            range
        })
        .collect()
}

/// Puts `records` into a fresh store in `dir` and returns its only pack twice: as it lies on
/// disk while the writer is still open (unsealed), and after the writer was dropped (sealed).
fn pack_images(dir: &Path, records: &[(Vec<u8>, Vec<u8>)]) -> (Vec<u8>, Vec<u8>) {
    let store = PackStore::open(dir, PackConfig::default()).expect("open the writer");
    for (key, value) in records {
        store.put(key, value).expect("put");
    }
    store.flush().expect("flush");
    let unsealed = fs::read(dir.join(FIRST_PACK)).expect("read the open pack");
    drop(store);
    let sealed = fs::read(dir.join(FIRST_PACK)).expect("read the sealed pack");
    assert!(sealed.starts_with(&unsealed));
    assert_eq!(
        sealed.len(),
        unsealed.len() + records.len() * ENTRY_BYTES + FOOTER_BYTES
    );
    (unsealed, sealed)
}

#[test]
fn pack_files_follow_the_documented_layout() {
    assert_eq!(PACK_FORMAT_VERSION, 1);
    assert_eq!(PACK_NAMESPACE, *b"MESH");
    assert_eq!(MAX_KEY_BYTES, 64);
    assert_eq!(MAX_VALUE_BYTES, 4 << 20);
    assert_eq!(PackConfig::default(), config(1 << 30, 64 << 20, 4));

    let dir = TempDir::new("layout");
    let puts: [(&[u8], &[u8]); 3] = [
        (b"alpha", b"first value"),
        (b"", b""),
        (b"alpha", b"second"),
    ];
    let store = PackStore::open(dir.path(), PackConfig::default()).unwrap();
    for (key, value) in puts {
        store.put(key, value).unwrap();
    }
    drop(store);
    assert_eq!(pack_names(dir.path()), [FIRST_PACK]);
    assert!(dir.path().join("LOCK").exists());

    // The reference: the layout of STREAMING.md §7.9, written out by hand.
    let mut expected = header_bytes();
    let mut index = Vec::new();
    for (key, value) in puts {
        let record = record_bytes(key, value);
        index.extend_from_slice(&hash_bytes(key).to_le_bytes());
        index.extend_from_slice(&(expected.len() as u64).to_le_bytes());
        index.extend_from_slice(&(record.len() as u32).to_le_bytes());
        expected.extend_from_slice(&record);
    }
    let index_offset = expected.len() as u64;
    expected.extend_from_slice(&index);
    expected.extend_from_slice(b"CPI1");
    expected.extend_from_slice(&3_u32.to_le_bytes());
    expected.extend_from_slice(&hash_bytes(&index).to_le_bytes());
    expected.extend_from_slice(&index_offset.to_le_bytes());
    assert_eq!(fs::read(dir.path().join(FIRST_PACK)).unwrap(), expected);

    let store = PackStore::open_read_only(dir.path()).unwrap();
    assert_eq!(
        store.get(b"alpha").unwrap().as_deref(),
        Some(&b"second"[..])
    );
    assert_eq!(store.get(b"").unwrap().as_deref(), Some(&b""[..]));
    assert_eq!(store.get(b"beta").unwrap(), None);
    let usage = store.usage();
    assert_eq!(
        usage,
        PackUsage {
            packs: 1,
            bytes: expected.len() as u64,
            records: 2,
            hits: 2,
            misses: 1,
            corrupt: 0,
            evicted_packs: 0,
        }
    );
}

/// A value length from 0 to 256 KiB, uniform within each power of two (mean about 20 KiB).
fn value_len(rng: &mut Rng) -> usize {
    let bits = rng.range_u32(0, 19);
    if bits == 0 {
        return 0;
    }
    rng.range_u32(1 << (bits - 1), 1 << bits) as usize
}

#[test]
fn round_trip_of_10000_records_newest_wins_and_reopen_restores_all() {
    const PUTS: u64 = 10_000;
    let dir = TempDir::new("round-trip");
    let config = config(1 << 40, 16 << 20, 4);
    let mut rng = Rng::new(0x5EED, 1);
    // Key → seed and length of its newest value.
    let mut newest: BTreeMap<Vec<u8>, (u64, usize)> = BTreeMap::new();
    let mut keys: Vec<Vec<u8>> = Vec::new();
    let (mut overwrites, mut value_bytes) = (0, 0);
    let store = PackStore::open(dir.path(), config).unwrap();
    let started = Instant::now();
    for i in 0..PUTS {
        let key = if i % 5 == 4 {
            // Every fifth put stores a new value under a key that was stored before.
            keys[rng.range_u32(0, keys.len() as u32) as usize].clone()
        } else {
            let len = match i {
                0 => 1,
                1 => MAX_KEY_BYTES,
                _ => rng.range_u32(1, MAX_KEY_BYTES as u32 + 1) as usize,
            };
            bytes(hash_combine(0xC0DE, i), len)
        };
        let len = match i {
            2 => 0,
            3 => 256 << 10,
            _ => value_len(&mut rng),
        };
        let seed = hash_combine(0xDA7A, i);
        store.put(&key, &bytes(seed, len)).unwrap();
        value_bytes += len;
        match newest.insert(key.clone(), (seed, len)) {
            Some(_) => overwrites += 1,
            None => keys.push(key),
        }
    }
    let put_time = started.elapsed();
    let written = store.usage();
    assert!(written.packs >= 10, "{written:?}");
    // Reads every newest value and returns the time spent inside `get`.
    let check = |store: &PackStore| {
        let mut get_time = Duration::ZERO;
        for (key, &(seed, len)) in &newest {
            let started = Instant::now();
            let value = store.get(key).unwrap();
            get_time += started.elapsed();
            let value = value.unwrap_or_else(|| panic!("key {key:02x?} is missing"));
            assert!(
                value == bytes(seed, len),
                "key {key:02x?} has a wrong value"
            );
        }
        for i in 0..200 {
            let absent = bytes(hash_combine(0x0AB5, i), 9 + i as usize % 56);
            if !newest.contains_key(&absent) {
                assert_eq!(store.get(&absent).unwrap(), None);
            }
        }
        let usage = store.usage();
        assert_eq!(usage.records, newest.len() as u64, "{usage:?}");
        assert_eq!(usage.corrupt, 0, "{usage:?}");
        assert!(store.take_damaged_packs().is_empty());
        get_time
    };
    let live_bytes: usize = newest.values().map(|&(_, len)| len).sum();
    // Through the writer: every hit in a pack more than 4 generations old is written again.
    let refreshing_get_time = check(&store);
    let refreshed = store.usage();
    assert!(refreshed.bytes > written.bytes, "{refreshed:?}");
    drop(store);
    // Every multi-record pack stays within pack_bytes, index and footer included.
    for name in pack_names(dir.path()) {
        let len = fs::metadata(dir.path().join(&name)).unwrap().len();
        assert!(len <= config.pack_bytes, "{name}: {len} bytes");
    }

    let started = Instant::now();
    let store = PackStore::open(dir.path(), config).unwrap();
    let open_time = started.elapsed();
    check(&store);
    drop(store);
    let started = Instant::now();
    let store = PackStore::open_read_only(dir.path()).unwrap();
    let read_only_open_time = started.elapsed();
    let packs = store.usage().packs;
    // Pure reads: a read-only store never refreshes.
    let get_time = check(&store);
    assert_eq!(store.usage().bytes, fs_bytes(dir.path()));

    let mib = |bytes: f64| bytes / f64::from(1 << 20);
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    println!(
        "round trip: {PUTS} puts ({overwrites} overwrites), {} keys, {:.1} MiB of values put, \
         {:.1} MiB live; {} packs, {:.1} MiB after the puts",
        newest.len(),
        mib(value_bytes as f64),
        mib(live_bytes as f64),
        written.packs,
        mib(written.bytes as f64),
    );
    println!(
        "  put {:.0} ms ({:.0} MiB/s); reading every key through the writer {:.0} ms, \
         which refreshed {:.1} MiB into new packs",
        ms(put_time),
        mib(value_bytes as f64) / put_time.as_secs_f64(),
        ms(refreshing_get_time),
        mib((refreshed.bytes - written.bytes) as f64),
    );
    println!(
        "  reopen {:.1} ms (writer), {:.1} ms (read-only, {packs} sealed packs); \
         read-only get of every key {:.0} ms ({:.0} MiB/s, {:.1} us per get)",
        ms(open_time),
        ms(read_only_open_time),
        ms(get_time),
        mib(live_bytes as f64) / get_time.as_secs_f64(),
        get_time.as_secs_f64() * 1e6 / newest.len() as f64,
    );
}

/// Summed size of the pack files in `dir` in bytes.
fn fs_bytes(dir: &Path) -> u64 {
    pack_names(dir)
        .iter()
        .map(|name| fs::metadata(dir.join(name)).expect("pack metadata").len())
        .sum()
}

fn cold_key(i: u64) -> Vec<u8> {
    format!("cold-{i:06}").into_bytes()
}

fn cold_value(i: u64) -> Vec<u8> {
    bytes(1_000 + i, 600 + (i % 8) as usize * 100)
}

#[test]
fn budget_evicts_the_oldest_packs_and_refresh_keeps_hot_keys() {
    let dir = TempDir::new("budget");
    let config = config(1 << 20, 64 << 10, 4);
    let store = PackStore::open(dir.path(), config).unwrap();
    let hot: Vec<(Vec<u8>, Vec<u8>)> = (0..16)
        .map(|i| (format!("hot-{i:02}").into_bytes(), bytes(100 + i, 900)))
        .collect();
    for (key, value) in &hot {
        store.put(key, value).unwrap();
    }
    // Stored together with the hot keys and never read again.
    store.put(b"cold-early", &bytes(7, 900)).unwrap();
    assert!(store.get(b"cold-early").unwrap().is_some());
    let mut peak = 0;
    for i in 0..4_000 {
        store.put(&cold_key(i), &cold_value(i)).unwrap();
        let usage = store.usage();
        assert!(
            usage.bytes <= config.budget_bytes,
            "{usage:?} after put {i}"
        );
        peak = peak.max(usage.bytes);
        if i % 100 == 99 {
            for (key, value) in &hot {
                assert_eq!(
                    store.get(key).unwrap().as_ref(),
                    Some(value),
                    "after put {i}"
                );
            }
            assert!(store.usage().bytes <= config.budget_bytes);
        }
    }
    let usage = store.usage();
    // About 4 MB went through a 1 MiB budget in 64 KiB packs.
    assert!(usage.evicted_packs >= 30, "{usage:?}");
    assert!(usage.packs <= 17, "{usage:?}");
    assert_eq!(store.get(b"cold-early").unwrap(), None);
    for i in 0..2_000 {
        assert_eq!(store.get(&cold_key(i)).unwrap(), None, "cold key {i}");
    }
    for i in 3_900..4_000 {
        assert_eq!(
            store.get(&cold_key(i)).unwrap(),
            Some(cold_value(i)),
            "cold key {i}"
        );
    }
    // A fresh hit in the current pack writes nothing.
    let before = store.usage().bytes;
    assert!(store.get(&cold_key(3_999)).unwrap().is_some());
    assert_eq!(store.usage().bytes, before);
    let names = pack_names(dir.path());
    assert!(!names.iter().any(|name| name == FIRST_PACK), "{names:?}");
    for name in &names {
        let len = fs::metadata(dir.path().join(name)).unwrap().len();
        assert!(len <= config.pack_bytes, "{name}: {len} bytes");
    }
    drop(store);

    // After a restart the store is still within its budget and the hot keys are still there.
    let store = PackStore::open(dir.path(), config).unwrap();
    let reopened = store.usage();
    assert!(reopened.bytes <= config.budget_bytes, "{reopened:?}");
    for (key, value) in &hot {
        assert_eq!(store.get(key).unwrap().as_ref(), Some(value));
    }
    println!(
        "budget: peak {peak} B of {} B; {} packs evicted; {} packs, {} records left \
         ({} after a restart)",
        config.budget_bytes, usage.evicted_packs, usage.packs, usage.records, reopened.records
    );
}

#[test]
fn unreadable_packs_count_against_the_budget_and_go_in_their_turn() {
    let dir = TempDir::new("unreadable");
    fs::write(dir.path().join(FIRST_PACK), vec![0x55; 10_000]).unwrap();
    fs::write(dir.path().join("notes.txt"), b"not a pack").unwrap();
    let config = config(64 << 10, 16 << 10, 4);
    let store = PackStore::open(dir.path(), config).unwrap();
    let usage = store.usage();
    assert_eq!((usage.packs, usage.bytes, usage.corrupt), (1, 10_000, 1));
    let reports = store.take_damaged_packs();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert!(reports[0].path.ends_with(FIRST_PACK), "{}", reports[0]);
    for i in 0..60_u64 {
        store.put(&i.to_le_bytes(), &bytes(i, 1_000)).unwrap();
    }
    // New packs continue after the highest name; the budget deleted the oldest pack first.
    assert!(!dir.path().join(FIRST_PACK).exists());
    assert!(dir.path().join("pack-0000000002.cpk").exists());
    assert!(dir.path().join("notes.txt").exists());
    let usage = store.usage();
    assert!(
        usage.evicted_packs >= 1 && usage.bytes <= config.budget_bytes,
        "{usage:?}"
    );
    for i in 0..60_u64 {
        assert_eq!(store.get(&i.to_le_bytes()).unwrap(), Some(bytes(i, 1_000)));
    }
}

#[test]
fn truncation_at_every_byte_of_the_last_record_loses_only_that_record() {
    let dir = TempDir::new("truncate");
    let mut records = test_records(12);
    records.push((bytes(1, MAX_KEY_BYTES), bytes(2, 300)));
    let (unsealed, sealed) = pack_images(&dir.sub("writer"), &records);
    let last = record_ranges(&records).last().unwrap().clone();
    assert_eq!(last.end, unsealed.len());
    let mut opens = 0;
    for (name, image) in [("unsealed", &unsealed), ("sealed", &sealed)] {
        let case = dir.sub(name);
        let path = case.join(FIRST_PACK);
        // From the start of the last record to the full file: inside the last record, and for
        // the sealed pack also inside its index and footer.
        for cut in last.start..=image.len() {
            fs::write(&path, &image[..cut]).unwrap();
            let store = PackStore::open_read_only(&case).unwrap();
            opens += 1;
            for (i, (key, value)) in records.iter().enumerate() {
                let expected = (i + 1 < records.len() || cut >= last.end).then_some(value);
                assert_eq!(
                    store.get(key).unwrap().as_ref(),
                    expected,
                    "{name} pack cut to {cut} bytes, record {i}"
                );
            }
            // Leftover bytes of a record or of the index are damage, reported once.
            let clean = cut == last.start || cut == last.end || cut == image.len();
            let reports = store.take_damaged_packs();
            assert_eq!(
                reports.len(),
                usize::from(!clean),
                "cut to {cut}: {reports:?}"
            );
            assert_eq!(store.usage().corrupt, u64::from(!clean));
            assert!(store.take_damaged_packs().is_empty());
        }
    }
    println!(
        "truncation: {opens} cut-off packs opened (last record {} bytes)",
        last.len()
    );
}

#[test]
fn a_cut_off_pack_stays_as_it_is_and_new_records_go_to_new_packs() {
    let dir = TempDir::new("cut-off");
    let records = test_records(5);
    let (unsealed, _) = pack_images(&dir.sub("writer"), &records);
    let store_dir = dir.sub("store");
    let cut = &unsealed[..unsealed.len() - 3];
    fs::write(store_dir.join(FIRST_PACK), cut).unwrap();
    for round in 0..2 {
        let store = PackStore::open(&store_dir, PackConfig::default()).unwrap();
        // Rescanned on every open.
        assert_eq!(store.take_damaged_packs().len(), 1);
        for (i, (key, value)) in records.iter().enumerate() {
            assert_eq!(store.get(key).unwrap().as_ref(), (i < 4).then_some(value));
        }
        let key = format!("new-{round}");
        store.put(key.as_bytes(), b"value").unwrap();
        assert_eq!(
            store.get(key.as_bytes()).unwrap().as_deref(),
            Some(&b"value"[..])
        );
        drop(store);
        assert_eq!(fs::read(store_dir.join(FIRST_PACK)).unwrap(), cut);
    }
    assert_eq!(
        pack_names(&store_dir),
        [FIRST_PACK, "pack-0000000002.cpk", "pack-0000000003.cpk"]
    );
    let store = PackStore::open_read_only(&store_dir).unwrap();
    for key in [b"new-0", b"new-1"] {
        assert_eq!(store.get(key).unwrap().as_deref(), Some(&b"value"[..]));
    }
}

#[test]
fn a_flipped_byte_in_key_value_or_index_is_a_miss_never_a_panic() {
    let dir = TempDir::new("flip");
    let records = test_records(6);
    let (unsealed, sealed) = pack_images(&dir.sub("writer"), &records);
    let ranges = record_ranges(&records);
    let index = unsealed.len()..unsealed.len() + records.len() * ENTRY_BYTES;
    let footer = index.end..sealed.len();
    assert_eq!(footer.len(), FOOTER_BYTES);
    let mut cases = 0;
    for (name, image) in [("sealed", &sealed), ("unsealed", &unsealed)] {
        let case = dir.sub(name);
        let path = case.join(FIRST_PACK);
        for at in 0..image.len() {
            let owner = ranges.iter().position(|range| range.contains(&at));
            // Which records stay readable after the flip.
            let expected: Vec<bool> = (0..records.len())
                .map(|i| match owner {
                    // The header: the pack is not read at all.
                    _ if at < HEADER_BYTES => false,
                    // A sealed pack loses just the damaged record; an unsealed pack is scanned
                    // up to it.
                    Some(record) if name == "sealed" => i != record,
                    Some(record) => i < record,
                    // A damaged index rejects the whole pack.
                    None if index.contains(&at) => false,
                    // In the footer, a damaged magic, count or index offset leaves no footer,
                    // so the pack is scanned and every record survives; a damaged index hash
                    // rejects the index.
                    None => !(8..16).contains(&(at - footer.start)),
                })
                .collect();
            for mask in [0x01_u8, 0xFF] {
                let mut damaged = image.clone();
                damaged[at] ^= mask;
                fs::write(&path, &damaged).unwrap();
                let store = PackStore::open_read_only(&case).unwrap();
                let readable: Vec<bool> = records
                    .iter()
                    .map(|(key, value)| match store.get(key).unwrap() {
                        Some(got) => {
                            assert!(got == *value, "{name} byte {at} ^ {mask:#04x}: false hit");
                            true
                        }
                        None => false,
                    })
                    .collect();
                assert_eq!(readable, expected, "{name} byte {at} ^ {mask:#04x}");
                // Every flip is noticed once: on open or on the get that meets it. Only an
                // unknown format or namespace is not counted as corruption.
                let reports = store.take_damaged_packs();
                assert_eq!(
                    reports.len(),
                    1,
                    "{name} byte {at} ^ {mask:#04x}: {reports:?}"
                );
                let corrupt = u64::from(!(8..HEADER_BYTES).contains(&at));
                assert_eq!(
                    store.usage().corrupt,
                    corrupt,
                    "{name} byte {at} ^ {mask:#04x}"
                );
                cases += 1;
            }
        }
    }
    println!("flips: {cases} damaged packs opened, no false hit");
}

#[test]
fn a_damaged_record_is_dropped_reported_once_and_superseded_by_a_put() {
    let dir = TempDir::new("superseded");
    let records = test_records(4);
    let (_, sealed) = pack_images(&dir.sub("writer"), &records);
    let ranges = record_ranges(&records);
    let store_dir = dir.sub("store");
    let mut damaged = sealed;
    // The last value byte of record 2 (its hash is the last 8 bytes).
    damaged[ranges[2].end - 9] ^= 0x20;
    fs::write(store_dir.join(FIRST_PACK), &damaged).unwrap();
    let store = PackStore::open(&store_dir, PackConfig::default()).unwrap();
    // The index is intact, so opening finds nothing.
    assert!(store.take_damaged_packs().is_empty());
    let (key, value) = &records[2];
    assert_eq!(store.get(key).unwrap(), None);
    assert_eq!(store.get(key).unwrap(), None);
    let usage = store.usage();
    // The second get missed without reading the record again.
    assert_eq!((usage.corrupt, usage.misses, usage.records), (1, 2, 3));
    let reports = store.take_damaged_packs();
    assert_eq!(reports.len(), 1);
    assert!(
        reports[0].path.ends_with(FIRST_PACK) && reports[0].detail.contains("FNV-1a"),
        "{}",
        reports[0]
    );
    for i in [0, 1, 3] {
        assert_eq!(
            store.get(&records[i].0).unwrap().as_ref(),
            Some(&records[i].1)
        );
    }
    store.put(key, value).unwrap();
    assert_eq!(store.get(key).unwrap().as_ref(), Some(value));
    assert!(store.take_damaged_packs().is_empty());
    drop(store);
    // The damaged pack is never rewritten; the newer record shadows the damaged one.
    assert_eq!(fs::read(store_dir.join(FIRST_PACK)).unwrap(), damaged);
    let store = PackStore::open_read_only(&store_dir).unwrap();
    assert_eq!(store.get(key).unwrap().as_ref(), Some(value));
    assert_eq!(store.usage().corrupt, 0);
}

#[test]
fn keys_are_compared_verbatim() {
    // A sealed pack whose index files the record of `other` under the hash of `wanted`, as a
    // hash collision would.
    let dir = TempDir::new("verbatim");
    let mut pack = header_bytes();
    let record = record_bytes(b"other", b"value");
    let mut index = hash_bytes(b"wanted").to_le_bytes().to_vec();
    index.extend_from_slice(&(HEADER_BYTES as u64).to_le_bytes());
    index.extend_from_slice(&(record.len() as u32).to_le_bytes());
    pack.extend_from_slice(&record);
    let index_offset = pack.len() as u64;
    pack.extend_from_slice(&index);
    pack.extend_from_slice(b"CPI1");
    pack.extend_from_slice(&1_u32.to_le_bytes());
    pack.extend_from_slice(&hash_bytes(&index).to_le_bytes());
    pack.extend_from_slice(&index_offset.to_le_bytes());
    fs::write(dir.path().join(FIRST_PACK), &pack).unwrap();
    let store = PackStore::open_read_only(dir.path()).unwrap();
    assert_eq!(store.get(b"wanted").unwrap(), None);
    assert_eq!(store.get(b"other").unwrap(), None);
    let usage = store.usage();
    // An intact record of another key is a miss, not damage.
    assert_eq!((usage.records, usage.misses, usage.corrupt), (1, 2, 0));
    assert!(store.take_damaged_packs().is_empty());
}

#[test]
fn a_second_writer_gets_locked_and_can_open_read_only() {
    let dir = TempDir::new("lock");
    let first = PackStore::open(dir.path(), PackConfig::default()).unwrap();
    first.put(b"key", b"value").unwrap();
    assert!(matches!(
        PackStore::open(dir.path(), PackConfig::default()),
        Err(SaveError::Locked)
    ));
    let path = dir.path().to_path_buf();
    let refused = thread::spawn(move || {
        matches!(
            PackStore::open(&path, PackConfig::default()),
            Err(SaveError::Locked)
        )
    });
    assert!(refused.join().unwrap(), "a writer in another thread");
    // The fallback reads what the writer has written so far (its pack is still unsealed).
    let reader = PackStore::open_read_only(dir.path()).unwrap();
    assert_eq!(reader.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
    assert!(matches!(
        reader.put(b"key", b"other"),
        Err(SaveError::ReadOnly)
    ));
    reader.flush().unwrap();
    assert_eq!(
        SaveError::Locked.to_string(),
        "the pack store is locked by another writer"
    );
    // The lock goes with the writer.
    drop(first);
    let second = PackStore::open(dir.path(), PackConfig::default()).unwrap();
    assert_eq!(second.get(b"key").unwrap().as_deref(), Some(&b"value"[..]));
}

#[test]
fn keys_values_and_read_only_stores_are_checked() {
    let dir = TempDir::new("limits");
    let store = PackStore::open(dir.path(), PackConfig::default()).unwrap();
    let longest = [b'k'; MAX_KEY_BYTES];
    let too_long = [b'k'; MAX_KEY_BYTES + 1];
    let largest = bytes(1, MAX_VALUE_BYTES);
    store.put(&longest, &largest).unwrap();
    assert_eq!(store.get(&longest).unwrap().as_ref(), Some(&largest));
    assert!(matches!(
        store.put(&too_long, b"v"),
        Err(SaveError::KeyTooLong { len: 65 })
    ));
    assert!(matches!(
        store.get(&too_long),
        Err(SaveError::KeyTooLong { len: 65 })
    ));
    let too_large = vec![0; MAX_VALUE_BYTES + 1];
    assert!(matches!(
        store.put(b"k", &too_large),
        Err(SaveError::ValueTooLong { len }) if len == MAX_VALUE_BYTES + 1
    ));
    // Rejected puts store nothing.
    assert_eq!(store.usage().records, 1);
    assert_eq!(
        SaveError::KeyTooLong { len: 65 }.to_string(),
        "a key of 65 bytes exceeds the limit of 64 bytes"
    );
    drop(store);
    let reader = PackStore::open_read_only(dir.path()).unwrap();
    assert_eq!(reader.get(&longest).unwrap().as_ref(), Some(&largest));
    assert!(matches!(reader.put(b"k", b"v"), Err(SaveError::ReadOnly)));
    assert!(matches!(
        PackStore::open_read_only(&dir.path().join("missing")),
        Err(SaveError::Io { .. })
    ));
}

/// Number of keys in the concurrency test.
const KEYS: u32 = 2_000;

fn key_of(id: u32) -> Vec<u8> {
    let mut key = id.to_le_bytes().to_vec();
    key.resize(4 + (id % 61) as usize, b'k');
    key
}

/// Value of version `version` of key `id`: id, version, then up to 8 KiB derived from both.
fn value_of(id: u32, version: u32) -> Vec<u8> {
    let seed = hash_combine(u64::from(id), u64::from(version));
    let payload = bytes(seed, (seed % 8_192) as usize);
    [&id.to_le_bytes()[..], &version.to_le_bytes(), &payload].concat()
}

/// The version of a value read for key `id`; panics on any other content.
fn version_in(id: u32, value: &[u8]) -> u32 {
    assert!(
        value.len() >= 8,
        "a value of {} bytes for key {id}",
        value.len()
    );
    let stored_id = u32::from_le_bytes(value[..4].try_into().expect("4 bytes"));
    let version = u32::from_le_bytes(value[4..8].try_into().expect("4 bytes"));
    assert_eq!(stored_id, id, "a value of another key");
    assert!(value == value_of(id, version), "a torn value of key {id}");
    version
}

#[test]
fn eight_readers_and_one_writer_for_five_seconds() {
    let dir = TempDir::new("concurrent");
    let config = config(4 << 20, 256 << 10, 2);
    let store = Arc::new(PackStore::open(dir.path(), config).unwrap());
    let latest: Arc<Vec<AtomicU32>> = Arc::new((0..KEYS).map(|_| AtomicU32::new(0)).collect());
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (store, latest, stop) = (Arc::clone(&store), Arc::clone(&latest), Arc::clone(&stop));
        thread::spawn(move || {
            let mut rng = Rng::new(17, 1);
            let mut versions = vec![0_u32; KEYS as usize];
            let mut puts = 0_u64;
            while !stop.load(Ordering::Relaxed) {
                let id = rng.range_u32(0, KEYS);
                let version = versions[id as usize] + 1;
                versions[id as usize] = version;
                store.put(&key_of(id), &value_of(id, version)).unwrap();
                latest[id as usize].store(version, Ordering::Release);
                puts += 1;
            }
            puts
        })
    };
    let readers: Vec<_> = (0..8)
        .map(|reader| {
            let (store, latest, stop) =
                (Arc::clone(&store), Arc::clone(&latest), Arc::clone(&stop));
            thread::spawn(move || {
                let mut rng = Rng::new(23, reader);
                let (mut hits, mut misses) = (0_u64, 0_u64);
                while !stop.load(Ordering::Relaxed) {
                    // One id in 21 was never written.
                    let id = rng.range_u32(0, KEYS + KEYS / 20);
                    let floor = latest
                        .get(id as usize)
                        .map_or(0, |version| version.load(Ordering::Acquire));
                    match store.get(&key_of(id)).unwrap() {
                        None => misses += 1,
                        Some(value) => {
                            assert!(id < KEYS, "a value for the unwritten key {id}");
                            let version = version_in(id, &value);
                            // Newest wins: never older than what was put before the get
                            // began, never newer than what the writer has put.
                            let ceiling = latest[id as usize].load(Ordering::Acquire) + 1;
                            assert!(
                                (floor..=ceiling).contains(&version),
                                "key {id}: version {version} outside {floor}..={ceiling}"
                            );
                            hits += 1;
                        }
                    }
                }
                (hits, misses)
            })
        })
        .collect();
    let started = Instant::now();
    thread::sleep(Duration::from_secs(5));
    stop.store(true, Ordering::Relaxed);
    let puts = writer.join().unwrap();
    let (mut hits, mut misses) = (0, 0);
    for reader in readers {
        let (reader_hits, reader_misses) = reader.join().unwrap();
        hits += reader_hits;
        misses += reader_misses;
    }
    let seconds = started.elapsed().as_secs_f64();
    let usage = store.usage();
    assert_eq!(usage.hits + usage.misses, hits + misses, "{usage:?}");
    assert_eq!(usage.corrupt, 0, "{usage:?}");
    // Refreshing readers must not starve the writer.
    assert!(
        puts > 1_000 && hits > 1_000,
        "{puts} puts, {hits} hits in {seconds:.1} s: {usage:?}"
    );
    assert!(usage.evicted_packs > 0, "{usage:?}");
    assert!(usage.bytes <= config.budget_bytes, "{usage:?}");

    // With every thread stopped, each key reads its newest version or nothing: before and
    // after a restart.
    let survivors = |store: &PackStore| {
        let mut found = 0;
        for id in 0..KEYS {
            if let Some(value) = store.get(&key_of(id)).unwrap() {
                let newest = latest[id as usize].load(Ordering::Acquire);
                assert_eq!(version_in(id, &value), newest, "key {id}");
                found += 1;
            }
        }
        found
    };
    let before = survivors(&store);
    drop(store);
    let store = PackStore::open_read_only(dir.path()).unwrap();
    let after = survivors(&store);
    assert!(
        before > 0 && after > 0,
        "{before} and {after} keys survived"
    );
    println!(
        "concurrency: {seconds:.1} s, 1 writer: {puts} puts ({:.0}/s); 8 readers: {} gets \
         ({:.0}/s), {hits} hits, {misses} misses; {} packs evicted, {} B held; \
         {before} of {KEYS} keys readable at the end, {after} after a restart",
        puts as f64 / seconds,
        hits + misses,
        (hits + misses) as f64 / seconds,
        usage.evicted_packs,
        usage.bytes,
    );
}

/// Packs in the open-file tests: every put starts a new pack, as when many short writer
/// sessions each store a few meshes.
const MANY_PACKS: u32 = 300;

/// A store config whose packs hold exactly one record of [`one_pack_value`], and whose gets
/// never write (no refresh).
fn one_record_per_pack() -> PackConfig {
    config(1 << 30, PackConfig::MIN_PACK_BYTES, u32::MAX)
}

fn one_pack_key(i: u32) -> Vec<u8> {
    format!("key-{i:04}").into_bytes()
}

/// 3,000 bytes: a record of 3,026 bytes, so a second one would make a pack of the smallest size
/// larger than 4 KiB.
fn one_pack_value(i: u32) -> Vec<u8> {
    bytes(u64::from(i), 3_000)
}

/// How many handles hold pack files of `dir` open, or `None` where the platform cannot tell.
///
/// Windows counts the packs that an exclusive open (share mode 0) finds held: a sharing
/// violation in each of five tries a millisecond apart, so that a virus scanner's brief look at a
/// fresh file does not count.
#[cfg(windows)]
fn held_packs(dir: &Path) -> Option<usize> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `ERROR_SHARING_VIOLATION`.
    const SHARING_VIOLATION: i32 = 32;
    let held = pack_names(dir)
        .iter()
        .filter(|name| {
            let path = dir.join(name);
            (0..5).all(
                |_| match fs::OpenOptions::new().read(true).share_mode(0).open(&path) {
                    Ok(_) => false,
                    Err(error) if error.raw_os_error() == Some(SHARING_VIOLATION) => {
                        thread::sleep(Duration::from_millis(1));
                        true
                    }
                    Err(error) => panic!("{name}: {error}"),
                },
            )
        })
        .count();
    Some(held)
}

/// How many handles hold pack files of `dir` open: Linux counts the descriptors of this process
/// that name a pack of `dir`.
#[cfg(target_os = "linux")]
fn held_packs(dir: &Path) -> Option<usize> {
    let dir = fs::canonicalize(dir).expect("the store directory");
    let held = fs::read_dir("/proc/self/fd")
        .expect("the descriptor list")
        .filter_map(Result::ok)
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .filter(|target| {
            target.parent() == Some(dir.as_path())
                && target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("pack-"))
        })
        .count();
    Some(held)
}

/// Other platforms cannot count open files with the standard library.
#[cfg(not(any(windows, target_os = "linux")))]
fn held_packs(_dir: &Path) -> Option<usize> {
    None
}

#[test]
fn the_store_holds_a_bounded_number_of_pack_files_open() {
    // Far below MANY_PACKS: the store keeps at most 64 read handles, plus the writer's handle of
    // the pack being written and the handles of gets in progress (none here).
    const OPEN_LIMIT: usize = 65;
    let dir = TempDir::new("open-files");
    let config = one_record_per_pack();
    let read_all = |store: &PackStore| {
        for i in 0..MANY_PACKS {
            assert_eq!(
                store.get(&one_pack_key(i)).unwrap(),
                Some(one_pack_value(i)),
                "key {i}"
            );
        }
    };
    // Checks the count right away, so that a failure names the step.
    let mut counts = Vec::new();
    let mut check = |step: &str, limit: usize| {
        let held = held_packs(dir.path());
        if let Some(held) = held {
            assert!(
                held <= limit,
                "{step}: {held} of {MANY_PACKS} pack files are held open, at most {limit} may be"
            );
        }
        counts.push(format!("{step}: {held:?}"));
    };

    let store = PackStore::open(dir.path(), config).unwrap();
    for i in 0..MANY_PACKS {
        store.put(&one_pack_key(i), &one_pack_value(i)).unwrap();
    }
    assert_eq!(store.usage().packs, MANY_PACKS);
    check("writer after the puts", OPEN_LIMIT);
    read_all(&store);
    check("writer after reading every pack", OPEN_LIMIT);
    drop(store);
    check("no store", 0);
    let store = PackStore::open(dir.path(), config).unwrap();
    check("reopened writer", OPEN_LIMIT);
    read_all(&store);
    check("reopened writer after reading every pack", OPEN_LIMIT);
    drop(store);
    let reader = PackStore::open_read_only(dir.path()).unwrap();
    read_all(&reader);
    check("read-only store after reading every pack", OPEN_LIMIT);
    drop(reader);
    // The count sees a handle the test holds itself, so a zero above is no blind spot.
    let own = fs::File::open(dir.path().join(FIRST_PACK)).unwrap();
    let control = held_packs(dir.path());
    drop(own);
    assert!(control.is_none_or(|held| held == 1), "{control:?}");
    println!(
        "open files of {MANY_PACKS} packs (None: not countable here): {}; control {control:?}",
        counts.join(", ")
    );
}

#[test]
fn a_pack_deleted_behind_the_stores_back_reads_as_misses() {
    // One record per pack; more packs than a store keeps read handles for (64), so the oldest
    // ones have none and a get has to open them.
    const PACKS: u32 = 96;
    let dir = TempDir::new("vanished");
    let config = one_record_per_pack();
    let store = PackStore::open(dir.path(), config).unwrap();
    for i in 0..PACKS {
        store.put(&one_pack_key(i), &one_pack_value(i)).unwrap();
    }
    drop(store);
    // A read-only store meets pack 1 deleted, a writer pack 2 (as a writer in another process,
    // or a user cleaning the cache, would delete them).
    let reader = PackStore::open_read_only(dir.path()).unwrap();
    fs::remove_file(dir.path().join(FIRST_PACK)).unwrap();
    for _ in 0..2 {
        let got = reader.get(&one_pack_key(0)).unwrap();
        assert!(got.is_none(), "a value of {:?} bytes", got.map(|v| v.len()));
    }
    let usage = reader.usage();
    assert_eq!(
        (usage.records, usage.hits, usage.misses, usage.corrupt),
        (u64::from(PACKS) - 1, 0, 2, 0),
        "{usage:?}"
    );
    assert!(reader.take_damaged_packs().is_empty());
    assert_eq!(
        reader.get(&one_pack_key(1)).unwrap(),
        Some(one_pack_value(1))
    );
    drop(reader);
    let store = PackStore::open(dir.path(), config).unwrap();
    fs::remove_file(dir.path().join("pack-0000000002.cpk")).unwrap();
    let got = store.get(&one_pack_key(1)).unwrap();
    assert!(got.is_none(), "a value of {:?} bytes", got.map(|v| v.len()));
    assert_eq!(store.usage().records, u64::from(PACKS) - 2);
    assert!(store.take_damaged_packs().is_empty());
    // A new record of the key is read again.
    store.put(&one_pack_key(1), b"again").unwrap();
    assert_eq!(
        store.get(&one_pack_key(1)).unwrap().as_deref(),
        Some(&b"again"[..])
    );
    assert_eq!(
        store.get(&one_pack_key(2)).unwrap(),
        Some(one_pack_value(2))
    );
}

/// Delays of the gets of `key` (whose value must be `expected`), one due every `spacing` until
/// `done`. A delay counts from the time the get was due, so the gets queued behind a slow one
/// count as late too.
fn timed_gets(
    store: &PackStore,
    key: &[u8],
    expected: &[u8],
    spacing: Duration,
    done: &AtomicBool,
) -> Vec<Duration> {
    let mut delays = Vec::new();
    let mut due = Instant::now();
    while !done.load(Ordering::Acquire) {
        due += spacing;
        while Instant::now() < due {
            std::hint::spin_loop();
        }
        let value = store.get(key).expect("a readable store");
        delays.push(due.elapsed());
        assert!(value.as_deref() == Some(expected), "the record of {key:?}");
    }
    delays.sort_unstable();
    delays
}

/// Timing probe of the handle rules of [`PackStore`]: gets due every 20 us of a small record in
/// the pack being written while another thread appends 4 MiB records to that pack, and, as the
/// control, of a record in a sealed pack that no write touches.
///
/// When gets read through the writer's handle, Windows serialised each one behind the write in
/// flight (every read and write on a handle opened without `FILE_FLAG_OVERLAPPED` is): measured
/// before the fix on an idle machine, 15.6 % and 16.0 % of the gets of the pack being written
/// came more than 250 us late, by up to the length of a write (about 1 ms). The probe fails when
/// those gets are late more often than the control's by more than 2 percentage points. Ignored
/// by default: a loaded machine preempts the readers for reasons of its own, and the two shares
/// then differ by chance. Run it on an idle machine with
/// `cargo test -p cp-save --test pack -- --ignored --nocapture`.
#[test]
#[ignore = "timing probe; run on an idle machine with --ignored --nocapture"]
fn gets_do_not_wait_for_large_writes_to_the_same_pack() {
    const SPACING: Duration = Duration::from_micros(20);
    const LATE: Duration = Duration::from_micros(250);
    const MAX_EXTRA_LATE_SHARE: f64 = 0.02;
    const LARGE_PUTS: u32 = 32;
    let dir = TempDir::new("no-wait");
    // 32 MiB packs hold 7 large records each; no eviction and no refresh, about 170 MiB on disk.
    let config = config(256 << 20, 32 << 20, u32::MAX);
    let store = Arc::new(PackStore::open(dir.path(), config).unwrap());
    let large = bytes(6, MAX_VALUE_BYTES);
    let (hot, cold) = (bytes(5, 512), bytes(7, 512));
    // The control record goes into pack 1, which large records then fill until it is sealed.
    store.put(b"cold", &cold).unwrap();
    let mut filler = 0_u32;
    while store.usage().packs < 2 {
        store.put(&filler.to_le_bytes(), &large).unwrap();
        filler += 1;
    }
    store.put(b"hot", &hot).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let (store, done, hot) = (Arc::clone(&store), Arc::clone(&done), hot.clone());
        thread::spawn(move || {
            let mut puts = Vec::new();
            for i in 0..LARGE_PUTS {
                let started = Instant::now();
                store.put(&(filler + i).to_le_bytes(), &large).unwrap();
                puts.push(started.elapsed());
                // The newest record of the hot key stays in the pack being written.
                store.put(b"hot", &hot).unwrap();
            }
            done.store(true, Ordering::Release);
            puts.sort_unstable();
            puts
        })
    };
    let reader = |key: &'static [u8], expected: Vec<u8>| {
        let (store, done) = (Arc::clone(&store), Arc::clone(&done));
        thread::spawn(move || timed_gets(&store, key, &expected, SPACING, &done))
    };
    let (hot_reader, cold_reader) = (reader(b"hot", hot), reader(b"cold", cold));
    let puts = writer.join().unwrap();
    let (hot_delays, cold_delays) = (hot_reader.join().unwrap(), cold_reader.join().unwrap());
    let percentile =
        |times: &[Duration], share: f64| times[((times.len() - 1) as f64 * share).round() as usize];
    let late_share = |delays: &[Duration]| {
        delays.iter().filter(|&&delay| delay > LATE).count() as f64 / delays.len() as f64
    };
    let (hot_late, cold_late) = (late_share(&hot_delays), late_share(&cold_delays));
    for (name, delays, late) in [
        ("pack being written", &hot_delays, hot_late),
        ("sealed pack (control)", &cold_delays, cold_late),
    ] {
        println!(
            "gets of the {name} during {LARGE_PUTS} puts of 4 MiB: {} gets due every \
             {SPACING:?}, {:.1} % later than {LATE:?}; delay p50 {:?}, p90 {:?}, p99 {:?}, \
             max {:?}",
            delays.len(),
            late * 100.0,
            percentile(delays, 0.5),
            percentile(delays, 0.9),
            percentile(delays, 0.99),
            delays[delays.len() - 1],
        );
    }
    println!("  put p50 {:?}", percentile(&puts, 0.5));
    assert!(
        hot_delays.len() >= 1_000 && cold_delays.len() >= 1_000,
        "{} and {} gets",
        hot_delays.len(),
        cold_delays.len()
    );
    assert!(
        hot_late <= cold_late + MAX_EXTRA_LATE_SHARE,
        "{:.1} % of the gets of the pack being written were later than {LATE:?}, {:.1} % of the \
         control's",
        hot_late * 100.0,
        cold_late * 100.0
    );
}

/// A fixed mix of puts, overwrites and refreshing gets, with evictions and one restart.
fn scripted_run(dir: &Path) -> PackUsage {
    let config = config(192 << 10, 16 << 10, 1);
    let mut rng = Rng::new(99, 3);
    let mut store = PackStore::open(dir, config).expect("open");
    for step in 0..4_000_u64 {
        let id = rng.range_u32(0, 300);
        let key = format!("key-{id}").into_bytes();
        if rng.range_u32(0, 4) == 0 {
            store.get(&key).expect("get");
        } else {
            let len = rng.range_u32(0, 2_000) as usize;
            let value = bytes(hash_combine(u64::from(id), step), len);
            store.put(&key, &value).expect("put");
        }
        if step == 2_000 {
            drop(store);
            store = PackStore::open(dir, config).expect("reopen");
        }
    }
    let usage = store.usage();
    drop(store);
    usage
}

#[test]
fn identical_put_sequences_give_byte_identical_files() {
    let dir = TempDir::new("determinism");
    let (a, b) = (dir.sub("a"), dir.sub("b"));
    let usage = scripted_run(&a);
    assert_eq!(scripted_run(&b), usage);
    let names = pack_names(&a);
    assert_eq!(pack_names(&b), names);
    assert!(usage.evicted_packs > 0 && usage.hits > 0, "{usage:?}");
    assert!(!names.iter().any(|name| name == FIRST_PACK), "{names:?}");
    for name in &names {
        let (left, right) = (
            fs::read(a.join(name)).unwrap(),
            fs::read(b.join(name)).unwrap(),
        );
        assert!(left == right, "{name} differs between the two runs");
    }
}

#[test]
fn the_store_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PackStore>();
    assert_send_sync::<SaveError>();
}

/// Whether `code` contains `word` as a whole identifier.
fn has_word(code: &str, word: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(word).any(|(at, _)| {
        !code[..at].chars().next_back().is_some_and(ident)
            && !code[at + word.len()..].chars().next().is_some_and(ident)
    })
}

#[test]
fn the_crate_has_no_unsafe_code() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let lib = fs::read_to_string(src.join("lib.rs")).unwrap();
    assert!(lib.contains("#![forbid(unsafe_code)]"));
    let mut files = 0;
    for entry in fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            assert!(
                !has_word(code, "unsafe"),
                "{}:{}: {line}",
                path.display(),
                number + 1
            );
        }
        files += 1;
    }
    assert_eq!(files, 6, "lib, error, io, record, index, pack");
}
