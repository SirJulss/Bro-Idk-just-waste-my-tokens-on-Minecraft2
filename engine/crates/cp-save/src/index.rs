//! The index and the footer that seal a pack (STREAMING.md §7.9).
//!
//! All integers are little-endian (contract §2.5 rule 4).
//!
//! | part | bytes |
//! |---|---|
//! | index | per record in file order: FNV-1a 64 of the key u64, record offset u64, record length u32: 20 B each |
//! | footer | `CPI1`, record count u32, FNV-1a 64 of the index u64, index offset u64: 24 B, the last bytes of the file |

use cp_core::hash::hash_bytes;

use crate::record::{HEADER_BYTES, MAX_RECORD_BYTES, RECORD_OVERHEAD, u32_at, u64_at};

/// Size of one index entry in bytes.
pub(crate) const ENTRY_BYTES: usize = 20;

/// Size of the footer in bytes.
pub(crate) const FOOTER_BYTES: usize = 24;

/// First bytes of the footer.
const FOOTER_MAGIC: [u8; 4] = *b"CPI1";

/// Where one record of a pack lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IndexEntry {
    /// FNV-1a 64 of the record's key.
    pub key_hash: u64,
    /// Byte offset of the record in its pack.
    pub offset: u64,
    /// Size of the record in bytes, head and hash included.
    pub len: u32,
}

/// Appends the index of `entries` (in file order) and the footer to `out`. `index_offset` is the
/// byte offset at which the index starts in the pack, the end of the last record.
pub(crate) fn encode(entries: &[IndexEntry], index_offset: u64, out: &mut Vec<u8>) {
    let count = u32::try_from(entries.len()).expect("a pack holds fewer than 2^32 records");
    let start = out.len();
    out.reserve(entries.len() * ENTRY_BYTES + FOOTER_BYTES);
    for entry in entries {
        out.extend_from_slice(&entry.key_hash.to_le_bytes());
        out.extend_from_slice(&entry.offset.to_le_bytes());
        out.extend_from_slice(&entry.len.to_le_bytes());
    }
    let index_hash = hash_bytes(&out[start..]);
    out.extend_from_slice(&FOOTER_MAGIC);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&index_hash.to_le_bytes());
    out.extend_from_slice(&index_offset.to_le_bytes());
}

/// A footer whose magic is present and whose index ends exactly where the footer starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Footer {
    /// Number of index entries.
    pub count: u32,
    /// FNV-1a 64 of the index bytes.
    pub index_hash: u64,
    /// Byte offset of the index in the pack.
    pub index_offset: u64,
}

impl Footer {
    /// Size of the index in bytes; at most the pack size, so it fits `usize`.
    pub(crate) fn index_bytes(&self) -> usize {
        self.count as usize * ENTRY_BYTES
    }
}

/// Reads the last [`FOOTER_BYTES`] of a pack of `file_len` bytes.
///
/// `None` means the pack has no footer and is scanned instead: the magic is missing, or the
/// index the footer describes would not end exactly at the footer (a torn or damaged footer).
pub(crate) fn parse_footer(tail: &[u8; FOOTER_BYTES], file_len: u64) -> Option<Footer> {
    if tail[..4] != FOOTER_MAGIC {
        return None;
    }
    let footer = Footer {
        count: u32_at(tail, 4),
        index_hash: u64_at(tail, 8),
        index_offset: u64_at(tail, 16),
    };
    let end = u64::from(footer.count)
        .checked_mul(ENTRY_BYTES as u64)?
        .checked_add(footer.index_offset)?
        .checked_add(FOOTER_BYTES as u64)?;
    (footer.index_offset >= HEADER_BYTES && end == file_len).then_some(footer)
}

/// Checks the index bytes against their footer and returns the entries in file order.
///
/// The index must match its FNV-1a hash, and its records must tile the pack without a gap from
/// the end of the header to the start of the index, each with a valid record size. The error
/// describes the damage for a report.
pub(crate) fn parse_index(bytes: &[u8], footer: &Footer) -> Result<Vec<IndexEntry>, &'static str> {
    if bytes.len() != footer.index_bytes() {
        return Err("has an index of the wrong length");
    }
    if hash_bytes(bytes) != footer.index_hash {
        return Err("has an index that fails its FNV-1a hash");
    }
    let mut entries = Vec::with_capacity(footer.count as usize);
    let mut next = HEADER_BYTES;
    // The length check above leaves no remainder.
    for raw in bytes.as_chunks::<ENTRY_BYTES>().0 {
        let entry = IndexEntry {
            key_hash: u64_at(raw, 0),
            offset: u64_at(raw, 8),
            len: u32_at(raw, 16),
        };
        let len = entry.len as usize;
        if entry.offset != next || !(RECORD_OVERHEAD..=MAX_RECORD_BYTES).contains(&len) {
            return Err("has an index whose records do not tile the pack");
        }
        next += u64::from(entry.len);
        entries.push(entry);
    }
    if next != footer.index_offset {
        return Err("has an index whose records do not end where the index starts");
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Vec<IndexEntry>, u64) {
        let entries = vec![
            IndexEntry {
                key_hash: 11,
                offset: HEADER_BYTES,
                len: 30,
            },
            IndexEntry {
                key_hash: 22,
                offset: HEADER_BYTES + 30,
                len: 18,
            },
        ];
        (entries, HEADER_BYTES + 48)
    }

    #[test]
    fn index_and_footer_round_trip() {
        let (entries, index_offset) = sample();
        let mut out = Vec::new();
        encode(&entries, index_offset, &mut out);
        assert_eq!(out.len(), 2 * ENTRY_BYTES + FOOTER_BYTES);
        let file_len = index_offset + out.len() as u64;
        let tail: &[u8; FOOTER_BYTES] = out[out.len() - FOOTER_BYTES..].try_into().unwrap();
        let footer = parse_footer(tail, file_len).unwrap();
        assert_eq!(
            footer,
            Footer {
                count: 2,
                index_hash: hash_bytes(&out[..2 * ENTRY_BYTES]),
                index_offset,
            }
        );
        assert_eq!(&tail[..4], b"CPI1");
        assert_eq!(
            parse_index(&out[..2 * ENTRY_BYTES], &footer).unwrap(),
            entries
        );
        // A footer that does not end the file is no footer.
        assert_eq!(parse_footer(tail, file_len + 1), None);
        assert_eq!(parse_footer(tail, file_len - 1), None);
    }

    #[test]
    fn damaged_indexes_are_rejected() {
        let (entries, index_offset) = sample();
        let mut out = Vec::new();
        encode(&entries, index_offset, &mut out);
        let footer = parse_footer(
            out[out.len() - FOOTER_BYTES..].try_into().unwrap(),
            index_offset + out.len() as u64,
        )
        .unwrap();
        let index = &out[..2 * ENTRY_BYTES];
        for at in 0..index.len() {
            let mut damaged = index.to_vec();
            damaged[at] ^= 0x10;
            assert!(parse_index(&damaged, &footer).is_err(), "byte {at}");
        }
        // A consistent hash does not make a gap or an overlap acceptable.
        for bad in [
            vec![entries[0]],
            vec![
                entries[0],
                IndexEntry {
                    offset: HEADER_BYTES + 31,
                    ..entries[1]
                },
            ],
            vec![
                IndexEntry {
                    len: 10,
                    ..entries[0]
                },
                entries[1],
            ],
        ] {
            let mut raw = Vec::new();
            encode(&bad, index_offset, &mut raw);
            let index_len = bad.len() * ENTRY_BYTES;
            let footer = parse_footer(
                raw[index_len..].try_into().unwrap(),
                index_offset + raw.len() as u64,
            )
            .unwrap();
            assert!(parse_index(&raw[..index_len], &footer).is_err(), "{bad:?}");
        }
    }
}
