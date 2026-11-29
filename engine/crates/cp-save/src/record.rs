//! The pack header and the records that follow it (STREAMING.md §7.9).
//!
//! All integers are little-endian (contract §2.5 rule 4).
//!
//! | part | bytes |
//! |---|---|
//! | header | `CPPACK01`, format u32 ([`PACK_FORMAT_VERSION`]), namespace `[u8; 4]` ([`PACK_NAMESPACE`]): 16 B |
//! | record | `CPR1`, key length u16, value length u32, key, value, FNV-1a 64 of key‖value: 18 B + key + value |

use std::ops::Range;

use cp_core::hash::hash_bytes;

/// Longest key in bytes. Keys are stored and compared verbatim; the disk mesh cache uses keys of
/// exactly this length (STREAMING.md §5.6).
pub const MAX_KEY_BYTES: usize = 64;

/// Longest value in bytes (4 MiB).
pub const MAX_VALUE_BYTES: usize = 4 << 20;

/// Version of the pack file layout, stored in every pack header. Packs of another version are
/// not read; they stay on disk until the budget deletes them.
pub const PACK_FORMAT_VERSION: u32 = 1;

/// Namespace stored in every pack header. E3 has one pack store, the disk mesh cache, so every
/// pack carries `MESH`; packs of another namespace are not read.
pub const PACK_NAMESPACE: [u8; 4] = *b"MESH";

/// First bytes of every pack.
const PACK_MAGIC: [u8; 8] = *b"CPPACK01";

/// Size of the pack header in bytes; the first record starts here.
pub(crate) const HEADER_BYTES: u64 = 16;

/// First bytes of every record.
const RECORD_MAGIC: [u8; 4] = *b"CPR1";

/// Size of the record head (magic and both lengths) in bytes.
pub(crate) const HEAD_BYTES: usize = 10;

/// Size of the trailing FNV-1a hash of a record in bytes.
const HASH_BYTES: usize = 8;

/// Bytes a record adds to its key and value.
pub(crate) const RECORD_OVERHEAD: usize = HEAD_BYTES + HASH_BYTES;

/// Size of the largest valid record in bytes; fits a `u32`.
pub(crate) const MAX_RECORD_BYTES: usize = RECORD_OVERHEAD + MAX_KEY_BYTES + MAX_VALUE_BYTES;

/// The header of a new pack.
pub(crate) fn header() -> [u8; HEADER_BYTES as usize] {
    let mut header = [0; HEADER_BYTES as usize];
    header[..8].copy_from_slice(&PACK_MAGIC);
    header[8..12].copy_from_slice(&PACK_FORMAT_VERSION.to_le_bytes());
    header[12..].copy_from_slice(&PACK_NAMESPACE);
    header
}

/// Why a pack header cannot be read.
#[derive(Debug)]
pub(crate) struct HeaderProblem {
    /// Description for the damage report.
    pub detail: String,
    /// Whether this is damage (no pack magic) rather than a pack of another version or namespace.
    pub corrupt: bool,
}

/// Checks the magic, the format version and the namespace of a pack header.
pub(crate) fn check_header(header: &[u8; HEADER_BYTES as usize]) -> Result<(), HeaderProblem> {
    if header[..8] != PACK_MAGIC {
        return Err(HeaderProblem {
            detail: "has no pack header".to_owned(),
            corrupt: true,
        });
    }
    let format = u32_at(header, 8);
    if format != PACK_FORMAT_VERSION {
        return Err(HeaderProblem {
            detail: format!(
                "has pack format {format}; this engine reads format {PACK_FORMAT_VERSION}"
            ),
            corrupt: false,
        });
    }
    if header[12..] != PACK_NAMESPACE {
        return Err(HeaderProblem {
            detail: format!(
                "belongs to namespace \"{}\", not \"{}\"",
                header[12..].escape_ascii(),
                PACK_NAMESPACE.escape_ascii()
            ),
            corrupt: false,
        });
    }
    Ok(())
}

/// Appends the record of `key` and `value` to `out` and returns the FNV-1a hash of the key, the
/// key's entry in the index.
///
/// # Panics
/// If the key or the value exceeds its limit; the public API checks both first.
pub(crate) fn encode(key: &[u8], value: &[u8], out: &mut Vec<u8>) -> u64 {
    assert!(
        key.len() <= MAX_KEY_BYTES && value.len() <= MAX_VALUE_BYTES,
        "record limits are checked before encoding"
    );
    let start = out.len();
    out.reserve(RECORD_OVERHEAD + key.len() + value.len());
    out.extend_from_slice(&RECORD_MAGIC);
    // Both casts are lossless: the lengths are within the limits asserted above.
    out.extend_from_slice(&(key.len() as u16).to_le_bytes());
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(key);
    out.extend_from_slice(value);
    let hash = hash_bytes(&out[start + HEAD_BYTES..]);
    out.extend_from_slice(&hash.to_le_bytes());
    hash_bytes(key)
}

/// Key and value lengths from a record head, both within their limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    /// Key length in bytes, at most [`MAX_KEY_BYTES`].
    pub key_len: usize,
    /// Value length in bytes, at most [`MAX_VALUE_BYTES`].
    pub value_len: usize,
}

impl Head {
    /// Size of the whole record in bytes, at most [`MAX_RECORD_BYTES`].
    pub(crate) fn record_len(self) -> usize {
        RECORD_OVERHEAD + self.key_len + self.value_len
    }
}

/// Reads a record head. The error describes the damage for a report.
pub(crate) fn parse_head(head: &[u8; HEAD_BYTES]) -> Result<Head, &'static str> {
    if head[..4] != RECORD_MAGIC {
        return Err("has no record magic");
    }
    let key_len = usize::from(u16::from_le_bytes([head[4], head[5]]));
    let value_len = u32_at(head, 6) as usize;
    if key_len > MAX_KEY_BYTES {
        return Err("names a key longer than 64 bytes");
    }
    if value_len > MAX_VALUE_BYTES {
        return Err("names a value longer than 4 MiB");
    }
    Ok(Head { key_len, value_len })
}

/// Byte ranges of the key and the value inside a valid record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// The key's bytes.
    pub key: Range<usize>,
    /// The value's bytes.
    pub value: Range<usize>,
}

/// Validates one complete record: its head, its length and the FNV-1a hash of key‖value. The
/// error describes the damage for a report.
pub(crate) fn parse(record: &[u8]) -> Result<Parsed, &'static str> {
    let head: &[u8; HEAD_BYTES] = record
        .get(..HEAD_BYTES)
        .and_then(|head| head.try_into().ok())
        .ok_or("is shorter than a record head")?;
    let head = parse_head(head)?;
    if record.len() != head.record_len() {
        return Err("has a length that disagrees with its head");
    }
    let body_end = record.len() - HASH_BYTES;
    if hash_bytes(&record[HEAD_BYTES..body_end]) != u64_at(record, body_end) {
        return Err("fails its FNV-1a hash");
    }
    let key = HEAD_BYTES..HEAD_BYTES + head.key_len;
    Ok(Parsed {
        value: key.end..body_end,
        key,
    })
}

/// The little-endian `u32` at byte `at` of `bytes`.
pub(crate) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("a 4-byte slice"))
}

/// The little-endian `u64` at byte `at` of `bytes`.
pub(crate) fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("an 8-byte slice"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_round_trip_and_follow_the_layout() {
        let mut out = vec![0xAA];
        let key_hash = encode(b"key", b"value", &mut out);
        assert_eq!(key_hash, hash_bytes(b"key"));
        let record = &out[1..];
        let mut expected = b"CPR1".to_vec();
        expected.extend_from_slice(&3_u16.to_le_bytes());
        expected.extend_from_slice(&5_u32.to_le_bytes());
        expected.extend_from_slice(b"keyvalue");
        expected.extend_from_slice(&hash_bytes(b"keyvalue").to_le_bytes());
        assert_eq!(record, &expected[..]);
        let parsed = parse(record).unwrap();
        assert_eq!(&record[parsed.key], b"key");
        assert_eq!(&record[parsed.value], b"value");
    }

    #[test]
    fn limits_and_empty_parts() {
        let mut out = Vec::new();
        encode(b"", b"", &mut out);
        assert_eq!(out.len(), RECORD_OVERHEAD);
        let parsed = parse(&out).unwrap();
        assert!(parsed.key.is_empty() && parsed.value.is_empty());

        let key = [7_u8; MAX_KEY_BYTES];
        let value = vec![9_u8; MAX_VALUE_BYTES];
        out.clear();
        encode(&key, &value, &mut out);
        assert_eq!(out.len(), MAX_RECORD_BYTES);
        assert!(u32::try_from(MAX_RECORD_BYTES).is_ok());
        let parsed = parse(&out).unwrap();
        assert_eq!(parsed.value.len(), MAX_VALUE_BYTES);

        // Heads naming lengths beyond the limits are damage.
        let mut head = [0_u8; HEAD_BYTES];
        head[..4].copy_from_slice(b"CPR1");
        head[4..6].copy_from_slice(&65_u16.to_le_bytes());
        assert!(parse_head(&head).is_err());
        head[4..6].copy_from_slice(&64_u16.to_le_bytes());
        head[6..10].copy_from_slice(&((MAX_VALUE_BYTES + 1) as u32).to_le_bytes());
        assert!(parse_head(&head).is_err());
        head[6..10].copy_from_slice(&(MAX_VALUE_BYTES as u32).to_le_bytes());
        assert_eq!(
            parse_head(&head),
            Ok(Head {
                key_len: 64,
                value_len: MAX_VALUE_BYTES
            })
        );
    }

    #[test]
    fn every_single_byte_change_is_detected() {
        let mut record = Vec::new();
        encode(b"some key", b"some value bytes", &mut record);
        for at in 0..record.len() {
            for mask in [0x01_u8, 0x80, 0xFF] {
                let mut damaged = record.clone();
                damaged[at] ^= mask;
                assert!(parse(&damaged).is_err(), "byte {at} ^ {mask:#04x}");
            }
        }
        // Every truncation is detected too.
        for len in 0..record.len() {
            assert!(parse(&record[..len]).is_err(), "length {len}");
        }
    }

    #[test]
    fn headers_name_format_and_namespace() {
        let header = header();
        assert_eq!(&header[..8], b"CPPACK01");
        assert_eq!(u32_at(&header, 8), 1);
        assert_eq!(&header[12..], b"MESH");
        assert!(check_header(&header).is_ok());

        let mut other = header;
        other[8] = 2;
        let problem = check_header(&other).unwrap_err();
        assert!(!problem.corrupt, "{problem:?}");
        let mut other = header;
        other[12..].copy_from_slice(b"SAVE");
        let problem = check_header(&other).unwrap_err();
        assert!(
            !problem.corrupt && problem.detail.contains("SAVE"),
            "{problem:?}"
        );
        let mut other = header;
        other[0] = b'X';
        assert!(check_header(&other).unwrap_err().corrupt);
    }
}
