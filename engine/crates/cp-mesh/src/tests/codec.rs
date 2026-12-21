//! The mesh codec (STREAMING.md §5.5): bit-equal round trips of terrain meshes, the pinned
//! layout, and corrupt records that give errors, never panics.

use std::time::{Duration, Instant};

use cp_core::block::{BlockFlags, BlockRender, RenderClass};
use cp_core::face::{Face, Orientation};
use cp_core::hash::Rng;
use cp_core::ids::{BlockStateId, MaterialId};
use cp_core::quad::{PackedQuad, QuadError};

use super::fixtures::{Palette, base_pack, palette, random_authored, random_boxes};
use super::reference::check_invariants;
use super::terrain::{Style, Terrain, bench_chunks};
use crate::{
    ChunkMesh, FACE_STORAGE_ORDER, Layer, MESH_CODEC_VERSION, MESH_FORMAT_VERSION, MeshDecodeError,
    MeshInput, MeshTables, Mesher, PADDED_VOLUME, WALL_RANGE_OFFSET, padded_index,
};

/// 200 meshes: level-0 hills with trees and a sea (fixture palette), base-pack terrain with
/// caves and ridged mountains on levels 0 to 5, forest canopies and random boxes of every
/// class on levels 0 to 3; every fifth one with an authored mask. Each passes the mesh
/// invariant checks of the reference module.
fn terrain_meshes() -> Vec<ChunkMesh> {
    let terrain = Terrain::new(5);
    let (fixture, blocks) = palette();
    let (pack, states) = base_pack();
    let mut chunks: Vec<(&Palette, Vec<BlockStateId>, u8)> = Vec::new();
    for chunk in bench_chunks().into_iter().step_by(12).take(64) {
        chunks.push((&fixture, terrain.padded_chunk(&blocks, chunk), 0));
    }
    let styles = [
        Style {
            rough: false,
            caves: true,
        },
        Style {
            rough: true,
            caves: true,
        },
    ];
    for level in 0..=5_u8 {
        for (z, style) in styles.into_iter().enumerate() {
            for x in 0..8 {
                let y = [0, -1, 1, 0][x as usize % 4];
                let chunk = [x, y, 3 * z as i32];
                chunks.push((
                    &pack,
                    terrain.pack_chunk(&states, style, level, chunk),
                    level,
                ));
            }
        }
    }
    for x in 0..8 {
        chunks.push((&pack, terrain.canopy_chunk(&states, [x, 1]), 0));
    }
    let mut rng = Rng::new(0xC0DEC, 1);
    let everything = blocks.everything();
    for level in 0..32_u8 {
        chunks.push((&fixture, random_boxes(&mut rng, &everything, 40), level % 4));
    }
    assert_eq!(chunks.len(), 200);
    let mut mesher = Mesher::new();
    chunks
        .iter()
        .enumerate()
        .map(|(i, (palette, cells, level))| {
            let authored = if i % 5 == 0 {
                random_authored(&mut rng, 1 + i as u32 % 4)
            } else {
                None
            };
            let input = MeshInput {
                cells,
                authored: authored.as_deref(),
                level: *level,
                tables: palette.tables(),
            };
            let mesh = mesher.mesh(&input).expect("a valid chunk");
            check_invariants(&mesh, &format!("terrain mesh {i}"));
            mesh
        })
        .collect()
}

fn encoded(mesh: &ChunkMesh) -> Vec<u8> {
    let mut bytes = Vec::new();
    mesh.encode(&mut bytes);
    bytes
}

#[test]
fn terrain_meshes_round_trip_bit_equal() {
    let meshes = terrain_meshes();
    let (mut bytes, mut again) = (Vec::new(), Vec::new());
    let (mut quads, mut walls, mut authored) = (0, 0, 0);
    let mut layers = [0; Layer::COUNT];
    for (i, mesh) in meshes.iter().enumerate() {
        bytes.clear();
        mesh.encode(&mut bytes);
        assert_eq!(bytes.len(), 231 + 8 * mesh.quads.len(), "mesh {i}");
        let decoded = ChunkMesh::decode(&bytes).unwrap_or_else(|error| panic!("mesh {i}: {error}"));
        assert_eq!(&decoded, mesh, "mesh {i}");
        again.clear();
        decoded.encode(&mut again);
        assert_eq!(again, bytes, "mesh {i} re-encodes to the same bytes");
        quads += mesh.quads.len();
        walls += mesh.wall_len();
        authored += mesh.quads.iter().filter(|quad| quad.is_authored()).count();
        for layer in Layer::ALL {
            layers[layer.index()] += usize::from(!mesh.layer(layer).is_empty());
        }
    }
    assert!(
        quads > 50_000 && walls > 1000 && authored > 100 && layers.iter().all(|&n| n > 10),
        "quads {quads}, walls {walls}, authored {authored}, meshes with each layer {layers:?}"
    );
}

#[test]
fn the_layout_is_pinned() {
    // One stone cell at (3, 4, 5) in air: one 1 x 1 quad per face, no walls.
    let flags = [BlockFlags::empty(), BlockFlags::SOLID | BlockFlags::OPAQUE];
    let stone = BlockRender::oriented(RenderClass::Cube, [MaterialId(7); 6], Orientation::IDENTITY);
    let render = [BlockRender::NONE, stone];
    let cull_group = [0, 0];
    let mut cells = vec![BlockStateId::AIR; PADDED_VOLUME];
    cells[padded_index(3, 4, 5)] = BlockStateId(1);
    let input = MeshInput {
        cells: &cells,
        authored: None,
        level: 0,
        tables: MeshTables {
            flags: &flags,
            render: &render,
            cull_group: &cull_group,
        },
    };
    let mesh = Mesher::new().mesh(&input).expect("valid input");

    // The record from the documented layout, written out field by field.
    let mut expected: Vec<u8> = vec![3, 0, 0, 0, 1, 0, 0, 0, 6, 0, 0, 0];
    for face in FACE_STORAGE_ORDER {
        // w0: x | y << 5 | z << 10 | (w - 1) << 15 | (h - 1) << 20 | face << 25.
        let w0: u32 = 3 | 4 << 5 | 5 << 10 | (face.index() as u32) << 25;
        let appearance = stone.face(face);
        let w1 = u32::from(appearance.material.0) | u32::from(appearance.uv_rot) << 16;
        expected.extend(w0.to_le_bytes());
        expected.extend(w1.to_le_bytes());
    }
    // Opaque: first 0, one quad in each regular range; bounds and regular bounds the cell.
    expected.extend(0_u32.to_le_bytes());
    for slot in 0..12_u32 {
        expected.extend(u32::from(slot < 6).to_le_bytes());
    }
    for _ in 0..2 {
        expected.extend([1, 3, 4, 5, 3, 4, 5]);
    }
    expected.extend([0; 7]);
    // Cutout and fluid: first 6, no quads, no boxes.
    for _ in 0..2 {
        expected.extend(6_u32.to_le_bytes());
        expected.extend([0; 48 + 21]);
    }
    assert_eq!(expected.len(), 231 + 6 * 8);
    // `encode` appends.
    let mut bytes = vec![0xAA];
    mesh.encode(&mut bytes);
    assert_eq!((bytes[0], &bytes[1..]), (0xAA, expected.as_slice()));
    assert_eq!(ChunkMesh::decode(&expected), Ok(mesh));

    // The empty mesh: the versions, then zeros.
    let mut empty = vec![3, 0, 0, 0, 1, 0, 0, 0];
    empty.resize(231, 0);
    assert_eq!(encoded(&ChunkMesh::new()), empty);
    assert_eq!(ChunkMesh::decode(&empty), Ok(ChunkMesh::new()));
    assert_eq!((MESH_FORMAT_VERSION, MESH_CODEC_VERSION), (4, 1));
}

/// Decodes `bytes`; a record that is accepted re-encodes to exactly these bytes.
fn decode_checked(bytes: &[u8]) -> Result<ChunkMesh, MeshDecodeError> {
    let result = ChunkMesh::decode(bytes);
    if let Ok(mesh) = &result {
        assert_eq!(encoded(mesh), bytes, "an accepted record is canonical");
    }
    result
}

#[test]
fn bit_flips_give_errors_or_another_valid_mesh() {
    let meshes = terrain_meshes();
    let mut rng = Rng::new(0xF1195, 3);
    let (mut exhaustive, mut errors, mut accepted) = (0, 0, 0);
    for (i, mesh) in meshes.iter().enumerate() {
        let bytes = encoded(mesh);
        let quad_end = 12 + 8 * mesh.quads.len();
        // Every bit of the first ten records of at most 4 KiB, 1000 random bits of the others.
        let bits: Vec<usize> = if bytes.len() <= 4096 && exhaustive < 10 {
            exhaustive += 1;
            (0..bytes.len() * 8).collect()
        } else {
            (0..1000)
                .map(|_| rng.range_u32(0, (bytes.len() * 8) as u32) as usize)
                .collect()
        };
        for bit in bits {
            let mut flipped = bytes.clone();
            flipped[bit / 8] ^= 1 << (bit % 8);
            match decode_checked(&flipped) {
                Err(_) => errors += 1,
                Ok(other) => {
                    accepted += 1;
                    assert_ne!(&other, mesh, "mesh {i} bit {bit}");
                    // Only fields the codec cannot check change into another valid mesh: the
                    // cell and size of a quad (w0 bits 0-24), its material, rotation and
                    // authored flag (w1 bits 0-18). Versions, counts, ranges, boxes, faces,
                    // reserved and payload bits never do.
                    let byte = bit / 8;
                    assert!(
                        (12..quad_end).contains(&byte),
                        "mesh {i}: bit {bit} outside the quads was accepted"
                    );
                    let in_word = ((byte - 12) % 4) * 8 + bit % 8;
                    let limit = if (byte - 12) % 8 < 4 { 25 } else { 19 };
                    assert!(
                        in_word < limit,
                        "mesh {i}: bit {in_word} of a quad word accepted"
                    );
                }
            }
        }
    }
    assert!(
        exhaustive == 10 && errors > 100_000 && accepted > 1000,
        "exhaustive {exhaustive}, errors {errors}, accepted {accepted}"
    );
}

/// A mesh with quads in all three layers, walls, and at least two quads on +X and one on +Y
/// in the opaque layer.
fn rich_mesh(meshes: &[ChunkMesh]) -> &ChunkMesh {
    meshes
        .iter()
        .find(|mesh| {
            let opaque = mesh.layer(Layer::Opaque);
            opaque.counts[0] >= 2
                && opaque.counts[1] >= 1
                && opaque.wall_len() > 0
                && Layer::ALL
                    .iter()
                    .all(|&layer| !mesh.layer(layer).is_empty())
        })
        .expect("a terrain mesh with every layer and walls")
}

#[test]
fn truncated_long_and_foreign_records_are_errors() {
    let meshes = terrain_meshes();
    let bytes = encoded(rich_mesh(&meshes));
    for len in 0..bytes.len() {
        let result = ChunkMesh::decode(&bytes[..len]);
        let expected = if len < 12 {
            MeshDecodeError::Truncated { len }
        } else {
            MeshDecodeError::Length {
                expected: bytes.len() as u64,
                len,
            }
        };
        assert_eq!(result, Err(expected), "{len} bytes");
    }
    let mut long = bytes.clone();
    long.push(0);
    assert_eq!(
        ChunkMesh::decode(&long),
        Err(MeshDecodeError::Length {
            expected: bytes.len() as u64,
            len: bytes.len() + 1
        })
    );
    for found in [0, 2, 4, u32::MAX] {
        let mut foreign = bytes.clone();
        foreign[0..4].copy_from_slice(&found.to_le_bytes());
        assert_eq!(
            ChunkMesh::decode(&foreign),
            Err(MeshDecodeError::FormatVersion { found })
        );
    }
    for found in [0, 2, u32::MAX] {
        let mut foreign = bytes.clone();
        foreign[4..8].copy_from_slice(&found.to_le_bytes());
        assert_eq!(
            ChunkMesh::decode(&foreign),
            Err(MeshDecodeError::CodecVersion { found })
        );
    }
}

/// `mesh` with `change` applied, encoded (encode writes any mesh) and decoded.
fn decode_changed(
    mesh: &ChunkMesh,
    change: impl FnOnce(&mut ChunkMesh),
) -> Result<ChunkMesh, MeshDecodeError> {
    let mut changed = mesh.clone();
    change(&mut changed);
    ChunkMesh::decode(&encoded(&changed))
}

#[test]
fn inconsistent_meshes_are_errors() {
    let meshes = terrain_meshes();
    let mesh = rich_mesh(&meshes);
    let opaque = *mesh.layer(Layer::Opaque);
    assert_eq!(decode_changed(mesh, |_| {}).as_ref(), Ok(mesh));

    // A quad on a range of another face: the last +X quad counted as the first +Y quad.
    let last_x = opaque.counts[0] - 1;
    assert_eq!(
        decode_changed(mesh, |m| {
            m.layers[0].counts[0] -= 1;
            m.layers[0].counts[1] += 1;
        }),
        Err(MeshDecodeError::WrongRange {
            index: last_x,
            layer: Layer::Opaque,
            slot: 1
        })
    );
    // The first quad turned from +X to -X (same tangent axes, so it stays a valid quad).
    assert_eq!(
        decode_changed(mesh, |m| {
            m.quads[0].w0 = (m.quads[0].w0 & !(7 << 25)) | (Face::NegX as u32) << 25;
        }),
        Err(MeshDecodeError::WrongRange {
            index: 0,
            layer: Layer::Opaque,
            slot: 0
        })
    );
    // A wall quad moved off its boundary.
    let slot = (WALL_RANGE_OFFSET..12)
        .find(|&slot| opaque.counts[slot] > 0)
        .expect("a wall range");
    let wall = opaque.slot(slot).start;
    assert_eq!(
        decode_changed(mesh, |m| {
            let quad = m.quads[wall];
            let face = quad.face();
            let mut cell = quad.cell();
            cell[face.axis()] = if face.is_negative() { 1 } else { 30 };
            m.quads[wall] = PackedQuad::new(
                cell,
                quad.width(),
                quad.height(),
                face,
                quad.material(),
                quad.uv_rot(),
                quad.is_authored(),
            )
            .expect("a valid quad");
        }),
        Err(MeshDecodeError::WallOffBoundary { index: wall as u32 })
    );
    // Two quads of one range swapped.
    assert_eq!(
        decode_changed(mesh, |m| m.quads.swap(0, 1)),
        Err(MeshDecodeError::Unsorted { index: 1 })
    );
    // Ranges that do not follow each other or do not add up.
    let cutout_first = mesh.layer(Layer::Cutout).first;
    assert_eq!(
        decode_changed(mesh, |m| m.layers[1].first += 1),
        Err(MeshDecodeError::LayerStart {
            layer: Layer::Cutout,
            first: cutout_first + 1,
            expected: u64::from(cutout_first)
        })
    );
    let quads = mesh.quads.len() as u32;
    assert_eq!(
        decode_changed(mesh, |m| m.layers[2].counts[11] += 1),
        Err(MeshDecodeError::QuadCount {
            counted: u64::from(quads) + 1,
            quads
        })
    );
    // Boxes that differ from the quads: each box is compared with the box recomputed from
    // the quads, not with the other stored boxes.
    let bounds_error = |field| {
        Err(MeshDecodeError::Bounds {
            layer: Layer::Opaque,
            field,
        })
    };
    let regular = opaque.regular_bounds.expect("regular quads");
    assert_ne!(regular.min, regular.max, "more than one cell");
    assert_eq!(
        decode_changed(mesh, |m| m.layers[0].bounds = None),
        bounds_error("bounds")
    );
    assert_eq!(
        decode_changed(mesh, |m| {
            m.layers[0].regular_bounds = Some(crate::CellBounds::cell(regular.max));
        }),
        bounds_error("regular_bounds")
    );
    assert_eq!(
        decode_changed(mesh, |m| m.layers[0].wall_bounds = None),
        bounds_error("wall_bounds")
    );
    let empty = ChunkMesh::new();
    assert_eq!(
        decode_changed(&empty, |m| {
            m.layers[2].bounds = Some(crate::CellBounds::cell([0, 0, 0]));
        }),
        Err(MeshDecodeError::Bounds {
            layer: Layer::Fluid,
            field: "bounds"
        })
    );
    // Quads that are invalid or carry a payload.
    assert_eq!(
        decode_changed(mesh, |m| m.quads[3].w1 |= 1 << 19),
        Err(MeshDecodeError::Payload { index: 3 })
    );
    // Flip the reserved bit in the frozen v3 bytes. Encoding after the
    // mutation would intentionally create a fractional v4 record.
    let mut legacy = encoded(mesh);
    legacy[12 + 2 * 8 + 3] |= 1 << 4;
    assert!(matches!(
        ChunkMesh::decode(&legacy),
        Err(MeshDecodeError::InvalidQuad {
            index: 2,
            error: QuadError::ReservedBits { .. }
        })
    ));
    assert_eq!(
        decode_changed(mesh, |m| m.quads[1].w0 |= 7 << 25),
        Err(MeshDecodeError::InvalidQuad {
            index: 1,
            error: QuadError::InvalidFace { bits: 7 }
        })
    );
}

#[test]
fn boxes_are_encoded_canonically() {
    let meshes = terrain_meshes();
    let mesh = rich_mesh(&meshes);
    let bytes = encoded(mesh);
    // Layer `l`'s boxes start 52 bytes into its 73 bytes after the quads.
    let box_at =
        |layer: usize, which: usize| 12 + 8 * mesh.quads.len() + 73 * layer + 52 + 7 * which;
    let opaque = mesh.layer(Layer::Opaque);
    assert!(opaque.bounds.is_some());
    for (which, field) in ["bounds", "regular_bounds", "wall_bounds"]
        .into_iter()
        .enumerate()
    {
        for flag in [2_u8, 3, 0x80, 0xFF] {
            let mut corrupt = bytes.clone();
            corrupt[box_at(0, which)] = flag;
            assert_eq!(
                ChunkMesh::decode(&corrupt),
                Err(MeshDecodeError::BoxEncoding {
                    layer: Layer::Opaque,
                    field
                }),
                "{field} flag {flag}"
            );
        }
    }
    // An absent box with a stray byte, and a present box marked absent.
    let empty = ChunkMesh::new();
    let mut corrupt = encoded(&empty);
    let fluid_walls = 12 + 73 * 2 + 52 + 14;
    corrupt[fluid_walls + 4] = 1;
    assert_eq!(
        ChunkMesh::decode(&corrupt),
        Err(MeshDecodeError::BoxEncoding {
            layer: Layer::Fluid,
            field: "wall_bounds"
        })
    );
    let mut corrupt = bytes.clone();
    corrupt[box_at(0, 0)] = 0;
    let bounds = opaque.bounds.expect("present");
    let expected = if bounds.min == [0; 3] && bounds.max == [0; 3] {
        MeshDecodeError::Bounds {
            layer: Layer::Opaque,
            field: "bounds",
        }
    } else {
        MeshDecodeError::BoxEncoding {
            layer: Layer::Opaque,
            field: "bounds",
        }
    };
    assert_eq!(ChunkMesh::decode(&corrupt), Err(expected));
}

#[test]
fn every_error_has_a_message() {
    let errors = [
        MeshDecodeError::Truncated { len: 5 },
        MeshDecodeError::FormatVersion { found: 2 },
        MeshDecodeError::CodecVersion { found: 9 },
        MeshDecodeError::Length {
            expected: 239,
            len: 240,
        },
        MeshDecodeError::InvalidQuad {
            index: 4,
            error: QuadError::InvalidFace { bits: 6 },
        },
        MeshDecodeError::Payload { index: 1 },
        MeshDecodeError::LayerStart {
            layer: Layer::Fluid,
            first: 3,
            expected: 2,
        },
        MeshDecodeError::QuadCount {
            counted: 7,
            quads: 6,
        },
        MeshDecodeError::WrongRange {
            index: 0,
            layer: Layer::Cutout,
            slot: 7,
        },
        MeshDecodeError::WallOffBoundary { index: 8 },
        MeshDecodeError::Unsorted { index: 2 },
        MeshDecodeError::BoxEncoding {
            layer: Layer::Opaque,
            field: "wall_bounds",
        },
        MeshDecodeError::Bounds {
            layer: Layer::Opaque,
            field: "bounds",
        },
    ];
    for error in errors {
        let boxed: Box<dyn std::error::Error> = Box::new(error);
        let message = boxed.to_string();
        assert!(message.len() > 10, "{error:?}: {message}");
    }
    assert!(
        MeshDecodeError::InvalidQuad {
            index: 4,
            error: QuadError::InvalidFace { bits: 6 },
        }
        .to_string()
        .contains("invalid face bits 6")
    );
}

/// Encode and decode times over the 200 terrain meshes.
/// `cargo test -p cp-mesh --release --lib -- --ignored --nocapture bench_codec`.
/// Timings taken while other builds run on the machine are not reliable.
#[test]
#[ignore = "benchmark; run in release with --ignored --nocapture"]
#[allow(clippy::print_stdout)]
fn bench_codec() {
    const RUNS: u32 = 20;
    let meshes = terrain_meshes();
    let mut bytes = Vec::new();
    let (mut encode, mut decode) = (Duration::ZERO, Duration::ZERO);
    let (mut quads, mut total) = (0, 0);
    for _ in 0..RUNS {
        for mesh in &meshes {
            bytes.clear();
            let start = Instant::now();
            mesh.encode(&mut bytes);
            encode += start.elapsed();
            let start = Instant::now();
            let decoded = std::hint::black_box(ChunkMesh::decode(&bytes));
            decode += start.elapsed();
            assert!(decoded.is_ok());
            quads += mesh.quads.len();
            total += bytes.len();
        }
    }
    let n = f64::from(RUNS) * meshes.len() as f64;
    println!(
        "codec, {} terrain meshes x {RUNS} runs: {:.0} quads and {:.0} bytes per mesh; \
         encode {:.2} us, decode {:.2} us per mesh ({:.1} ns per quad)",
        meshes.len(),
        quads as f64 / n,
        total as f64 / n,
        encode.as_secs_f64() * 1e6 / n,
        decode.as_secs_f64() * 1e6 / n,
        decode.as_secs_f64() * 1e9 / quads as f64
    );
}
