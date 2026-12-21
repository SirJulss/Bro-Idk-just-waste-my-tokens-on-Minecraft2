//! The byte codec of [`ChunkMesh`] for the disk mesh cache (STREAMING.md §5.5, §5.6).
//!
//! # Layout
//! Little-endian, no padding; `231 + 8 · n` bytes for a mesh of `n` quads:
//!
//! | bytes | field |
//! |---|---|
//! | 0..4 | [`MESH_FORMAT_VERSION`] for half-cell meshes, 3 for whole-cell meshes |
//! | 4..8 | [`MESH_CODEC_VERSION`] |
//! | 8..12 | quad count `n` |
//! | 12..12 + 8n | the quads, `w0` then `w1` of each ([`PackedQuad`]) |
//! | then 3 × 73 | per layer in [`Layer`] order: `first` (u32), the twelve `counts` (u32 each), then the boxes `bounds`, `regular_bounds`, `wall_bounds`, each a `present` byte (0 or 1), `min` (3 bytes) and `max` (3 bytes), all zero when absent |
//!
//! # Validation
//! [`ChunkMesh::decode`] accepts a record only if it is the encoding of a mesh that keeps the
//! invariants of [`ChunkMesh`]: both versions match; the length matches the quad count; every
//! quad passes [`PackedQuad::validate`] and has payload 0; the layers follow each other from
//! quad 0 without gaps and their counts add up to the quad count; every quad lies in a range
//! of its own face, wall quads on the chunk boundary their face points to; inside a range the
//! quads are strictly ascending by `(plane, v, u)` of their min cell; every box is encoded
//! canonically and equals the box recomputed from the quads. Two quads covering the same cell
//! face are not detected, nor are changed materials, rotations or authored flags (the pack
//! store's record hash covers those, STREAMING.md §7.9). A rejected record is an error, never a
//! panic.

use core::fmt;

use cp_core::face::Face;
use cp_core::quad::{PackedQuad, QuadError};

use crate::MESH_FORMAT_VERSION;

/// This version requires all five fractional bits to be zero.
const WHOLE_CELL_FORMAT: u32 = 3;
use crate::mesh::{
    CellBounds, ChunkMesh, FACE_STORAGE_ORDER, Layer, LayerRanges, RANGES_PER_LAYER,
    WALL_RANGE_OFFSET,
};

/// Version of the byte layout of [`ChunkMesh::encode`] and of the checks of
/// [`ChunkMesh::decode`]. Part of the disk-cache key (STREAMING.md §5.6); bump it on every
/// change of either. A golden test pins the layout.
pub const MESH_CODEC_VERSION: u32 = 1;

/// Bytes of the header: both versions and the quad count.
const HEADER_BYTES: usize = 12;
/// Bytes of one quad.
const QUAD_BYTES: usize = 8;
/// Bytes of one box: the `present` flag, `min` and `max`.
const BOX_BYTES: usize = 7;
/// Bytes of the ranges of one layer: `first`, the counts and three boxes.
const LAYER_BYTES: usize = 4 + 4 * RANGES_PER_LAYER + 3 * BOX_BYTES;
/// Bytes after the quads.
const RANGE_BYTES: usize = Layer::COUNT * LAYER_BYTES;

/// Length of the record of a mesh of `quads` quads.
const fn record_len(quads: u64) -> u64 {
    (HEADER_BYTES + RANGE_BYTES) as u64 + QUAD_BYTES as u64 * quads
}

/// Why [`ChunkMesh::decode`] rejected a record: it is corrupt, truncated, written by another
/// version, or does not describe a mesh the mesher makes. Field names refer to the layout of
/// the [`codec`](self) module; quad indices count from the first quad of the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshDecodeError {
    /// Shorter than the 12-byte header.
    Truncated {
        /// Length of the record in bytes.
        len: usize,
    },
    /// Written for another [`MESH_FORMAT_VERSION`].
    FormatVersion {
        /// The version in the record.
        found: u32,
    },
    /// Written by another [`MESH_CODEC_VERSION`].
    CodecVersion {
        /// The version in the record.
        found: u32,
    },
    /// The length does not match the quad count of the header.
    Length {
        /// Bytes the quad count calls for.
        expected: u64,
        /// Bytes of the record.
        len: usize,
    },
    /// A quad fails [`PackedQuad::validate`].
    InvalidQuad {
        /// Index of the quad.
        index: u32,
        /// What is wrong with it.
        error: QuadError,
    },
    /// A quad carries a class payload; mesh quads carry 0.
    Payload {
        /// Index of the quad.
        index: u32,
    },
    /// A layer does not start where the previous one ends (layer 0 at quad 0).
    LayerStart {
        /// The layer.
        layer: Layer,
        /// Its `first`.
        first: u32,
        /// Where it has to start.
        expected: u64,
    },
    /// The counts of the layers do not add up to the quad count.
    QuadCount {
        /// Sum of all counts.
        counted: u64,
        /// The quad count of the header.
        quads: u32,
    },
    /// A quad lies in a range of another face.
    WrongRange {
        /// Index of the quad.
        index: u32,
        /// The layer of the range.
        layer: Layer,
        /// The range slot (`0..12`): regular ranges, then wall ranges, in
        /// [`FACE_STORAGE_ORDER`].
        slot: u8,
    },
    /// A wall quad does not lie on the chunk boundary its face points to.
    WallOffBoundary {
        /// Index of the quad.
        index: u32,
    },
    /// A quad does not follow the previous quad of its range in the order `(plane, v, u)`.
    Unsorted {
        /// Index of the quad.
        index: u32,
    },
    /// A box is not encoded canonically: a `present` byte other than 0 or 1, or an absent box
    /// with non-zero bytes.
    BoxEncoding {
        /// The layer.
        layer: Layer,
        /// `"bounds"`, `"regular_bounds"` or `"wall_bounds"`.
        field: &'static str,
    },
    /// A box differs from the box of the quads it describes.
    Bounds {
        /// The layer.
        layer: Layer,
        /// `"bounds"`, `"regular_bounds"` or `"wall_bounds"`.
        field: &'static str,
    },
}

impl fmt::Display for MeshDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Truncated { len } => write!(
                f,
                "mesh record of {len} bytes is shorter than its {HEADER_BYTES}-byte header"
            ),
            Self::FormatVersion { found } => write!(
                f,
                "mesh record has format version {found}, this build reads {MESH_FORMAT_VERSION}"
            ),
            Self::CodecVersion { found } => write!(
                f,
                "mesh record has codec version {found}, this build reads {MESH_CODEC_VERSION}"
            ),
            Self::Length { expected, len } => write!(
                f,
                "mesh record has {len} bytes, its quad count calls for {expected}"
            ),
            Self::InvalidQuad { index, error } => write!(f, "quad {index} is invalid: {error}"),
            Self::Payload { index } => {
                write!(
                    f,
                    "quad {index} carries a class payload (mesh quads carry 0)"
                )
            }
            Self::LayerStart {
                layer,
                first,
                expected,
            } => write!(
                f,
                "the {layer:?} layer starts at quad {first} instead of {expected}"
            ),
            Self::QuadCount { counted, quads } => {
                write!(f, "the layers hold {counted} quads, the record {quads}")
            }
            Self::WrongRange { index, layer, slot } => write!(
                f,
                "quad {index} lies in range {slot} of the {layer:?} layer, which holds another face"
            ),
            Self::WallOffBoundary { index } => write!(
                f,
                "wall quad {index} does not lie on the chunk boundary of its face"
            ),
            Self::Unsorted { index } => write!(
                f,
                "quad {index} breaks the (plane, v, u) order of its range"
            ),
            Self::BoxEncoding { layer, field } => write!(
                f,
                "{field} of the {layer:?} layer is not encoded canonically"
            ),
            Self::Bounds { layer, field } => write!(
                f,
                "{field} of the {layer:?} layer differs from the box of its quads"
            ),
        }
    }
}

impl std::error::Error for MeshDecodeError {}

/// Reads the fields of a record front to back.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], MeshDecodeError> {
        let truncated = MeshDecodeError::Truncated {
            len: self.bytes.len(),
        };
        let bytes = self.bytes.get(self.at..self.at + N).ok_or(truncated)?;
        self.at += N;
        <[u8; N]>::try_from(bytes).map_err(|_| truncated)
    }

    fn u32(&mut self) -> Result<u32, MeshDecodeError> {
        self.take::<4>().map(u32::from_le_bytes)
    }

    fn bounds(
        &mut self,
        layer: Layer,
        field: &'static str,
    ) -> Result<Option<CellBounds>, MeshDecodeError> {
        let [present, x0, y0, z0, x1, y1, z1] = self.take::<BOX_BYTES>()?;
        let (min, max) = ([x0, y0, z0], [x1, y1, z1]);
        match present {
            0 if min == [0; 3] && max == [0; 3] => Ok(None),
            1 => Ok(Some(CellBounds { min, max })),
            _ => Err(MeshDecodeError::BoxEncoding { layer, field }),
        }
    }
}

/// The cells whose faces `quad` (a validated quad) covers, as a box.
pub(crate) fn quad_bounds(quad: PackedQuad) -> CellBounds {
    let face = quad.face();
    let min = quad.cell();
    let mut max = min;
    max[face.u_axis()] += quad.width() - 1;
    max[face.v_axis()] += quad.height() - 1;
    CellBounds { min, max }
}

/// The checks of the ranges, faces, order and boxes of a decoded mesh whose quads are valid.
fn check_ranges(mesh: &ChunkMesh) -> Result<(), MeshDecodeError> {
    let quads = mesh.quads.len() as u64;
    let mut next = 0_u64;
    for (layer, ranges) in Layer::ALL.into_iter().zip(&mesh.layers) {
        if u64::from(ranges.first) != next {
            return Err(MeshDecodeError::LayerStart {
                layer,
                first: ranges.first,
                expected: next,
            });
        }
        next += ranges
            .counts
            .iter()
            .map(|&count| u64::from(count))
            .sum::<u64>();
    }
    if next != quads {
        return Err(MeshDecodeError::QuadCount {
            counted: next,
            quads: quads as u32,
        });
    }
    // The ranges now cover the quads exactly, one after the other.
    let mut index = 0_usize;
    for (layer, ranges) in Layer::ALL.into_iter().zip(&mesh.layers) {
        // Regular and wall boxes of the layer.
        let mut boxes: [Option<CellBounds>; 2] = [None, None];
        for (slot, &count) in ranges.counts.iter().enumerate() {
            let face: Face = FACE_STORAGE_ORDER[slot % 6];
            let wall = slot >= WALL_RANGE_OFFSET;
            let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
            let boundary = if face.is_negative() { 0 } else { 63 };
            let mut previous = None;
            for _ in 0..count {
                let at = index as u32;
                let quad = *mesh.quads.get(index).ok_or(MeshDecodeError::QuadCount {
                    counted: next,
                    quads: quads as u32,
                })?;
                index += 1;
                if quad.face() != face {
                    return Err(MeshDecodeError::WrongRange {
                        index: at,
                        layer,
                        slot: slot as u8,
                    });
                }
                let cell = quad.cell_half();
                if wall && cell[n] != boundary {
                    return Err(MeshDecodeError::WallOffBoundary { index: at });
                }
                // The plane is `cell[n]` plus a constant of the face.
                let order = (cell[n], cell[v], cell[u]);
                if previous >= Some(order) {
                    return Err(MeshDecodeError::Unsorted { index: at });
                }
                previous = Some(order);
                let entry = &mut boxes[usize::from(wall)];
                *entry = CellBounds::union_of(*entry, Some(quad_bounds(quad)));
            }
        }
        let [regular, walls] = boxes;
        for (field, stored, actual) in [
            (
                "bounds",
                ranges.bounds,
                CellBounds::union_of(regular, walls),
            ),
            ("regular_bounds", ranges.regular_bounds, regular),
            ("wall_bounds", ranges.wall_bounds, walls),
        ] {
            if stored != actual {
                return Err(MeshDecodeError::Bounds { layer, field });
            }
        }
    }
    Ok(())
}

impl ChunkMesh {
    /// Appends the codec record of this mesh to `out` (layout in the [`codec`](self) module
    /// documentation; `231 + 8 · quads` bytes). Clear `out` first to reuse a buffer.
    ///
    /// Writes the fields as they are: `decode` gives back an equal mesh for every mesh the
    /// mesher makes, and an error for one that breaks the invariants of [`ChunkMesh`].
    ///
    /// # Panics
    /// If the mesh holds `2^32` quads or more (a refined chunk has fewer than `2^21` faces).
    pub fn encode(&self, out: &mut Vec<u8>) {
        let count =
            u32::try_from(self.quads.len()).expect("a chunk mesh holds fewer than 2^32 quads");
        out.reserve(HEADER_BYTES + QUAD_BYTES * self.quads.len() + RANGE_BYTES);
        let format = if self.quads.iter().any(|q| q.is_half()) {
            MESH_FORMAT_VERSION
        } else {
            WHOLE_CELL_FORMAT
        };
        out.extend_from_slice(&format.to_le_bytes());
        out.extend_from_slice(&MESH_CODEC_VERSION.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        for quad in &self.quads {
            out.extend_from_slice(&quad.w0.to_le_bytes());
            out.extend_from_slice(&quad.w1.to_le_bytes());
        }
        for ranges in &self.layers {
            out.extend_from_slice(&ranges.first.to_le_bytes());
            for count in ranges.counts {
                out.extend_from_slice(&count.to_le_bytes());
            }
            for bounds in [ranges.bounds, ranges.regular_bounds, ranges.wall_bounds] {
                match bounds {
                    Some(bounds) => {
                        out.push(1);
                        out.extend_from_slice(&bounds.min);
                        out.extend_from_slice(&bounds.max);
                    }
                    None => out.extend_from_slice(&[0; BOX_BYTES]),
                }
            }
        }
    }

    /// The mesh of a codec record made by [`ChunkMesh::encode`], validated as the
    /// [`codec`](self) module documentation describes.
    ///
    /// # Errors
    /// [`MeshDecodeError`] for a record that is truncated or too long, written by another
    /// format or codec version, or that does not describe a valid mesh. Never panics.
    pub fn decode(bytes: &[u8]) -> Result<ChunkMesh, MeshDecodeError> {
        Self::decode_record(bytes, None)
    }

    /// Decode a disk-cache record in the context of its key.
    ///
    /// # Errors
    /// As for [`Self::decode`]. Also rejects half cells at the wrong level.
    pub fn decode_at_level(bytes: &[u8], level: u8) -> Result<ChunkMesh, MeshDecodeError> {
        Self::decode_record(bytes, Some(level))
    }

    fn decode_record(bytes: &[u8], level: Option<u8>) -> Result<ChunkMesh, MeshDecodeError> {
        if bytes.len() < HEADER_BYTES {
            return Err(MeshDecodeError::Truncated { len: bytes.len() });
        }
        let mut reader = Reader { bytes, at: 0 };
        let format = reader.u32()?;
        if !matches!(format, MESH_FORMAT_VERSION | WHOLE_CELL_FORMAT) {
            return Err(MeshDecodeError::FormatVersion { found: format });
        }
        let codec = reader.u32()?;
        if codec != MESH_CODEC_VERSION {
            return Err(MeshDecodeError::CodecVersion { found: codec });
        }
        let count = reader.u32()?;
        let expected = record_len(u64::from(count));
        if bytes.len() as u64 != expected {
            return Err(MeshDecodeError::Length {
                expected,
                len: bytes.len(),
            });
        }
        let mut quads = Vec::with_capacity(count as usize);
        for index in 0..count {
            let quad = PackedQuad {
                w0: reader.u32()?,
                w1: reader.u32()?,
            };
            if format == WHOLE_CELL_FORMAT {
                quad.validate_legacy()
            } else if let Some(level) = level {
                quad.validate_at_level(level)
            } else {
                quad.validate()
            }
            .map_err(|error| MeshDecodeError::InvalidQuad { index, error })?;
            if quad.payload() != 0 {
                return Err(MeshDecodeError::Payload { index });
            }
            quads.push(quad);
        }
        if format == MESH_FORMAT_VERSION && !quads.iter().any(|q| q.is_half()) {
            return Err(MeshDecodeError::FormatVersion { found: format });
        }
        let mut layers = [LayerRanges::default(); Layer::COUNT];
        for (layer, ranges) in Layer::ALL.into_iter().zip(&mut layers) {
            ranges.first = reader.u32()?;
            for count in &mut ranges.counts {
                *count = reader.u32()?;
            }
            ranges.bounds = reader.bounds(layer, "bounds")?;
            ranges.regular_bounds = reader.bounds(layer, "regular_bounds")?;
            ranges.wall_bounds = reader.bounds(layer, "wall_bounds")?;
        }
        let mesh = ChunkMesh { quads, layers };
        check_ranges(&mesh)?;
        Ok(mesh)
    }
}
