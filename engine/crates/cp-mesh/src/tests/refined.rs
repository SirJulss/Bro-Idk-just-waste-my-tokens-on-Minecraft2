//! Cell-precise checks of the local half-cell path and its cache records.

use super::fixtures::{input, palette};
use crate::{ChunkMesh, Layer, MeshInput, Mesher, PADDED_VOLUME, padded_index};
use cp_core::face::Face;
use cp_core::ids::BlockStateId;

fn encode(mesh: &ChunkMesh) -> Vec<u8> {
    let mut bytes = Vec::new();
    mesh.encode(&mut bytes);
    bytes
}

#[test]
fn the_transition_is_a_single_greedy_mesh_with_no_internal_wall() {
    let (tables, b) = palette();
    let mut cells = vec![b.air; PADDED_VOLUME];
    for x in 0..32 {
        cells[padded_index(x, 0, 3)] = b.stone;
    }
    let input = input(&tables, &cells, None, 4);
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    // Two half-height cells across the middle of a 32-cell strip.
    let low = [
        b.stone, b.stone, b.stone, b.stone, b.air, b.air, b.air, b.air,
    ];
    let changes = [([15, 0, 3], low), ([16, 0, 3], low)];
    mesher
        .mesh_refined_into(&input, &changes, &mut mesh)
        .unwrap();
    let top = mesh.regular_quads(Layer::Opaque, Face::PosY);
    assert_eq!(top.len(), 3);
    assert_eq!(top[0].cell_half(), [30, 0, 6]);
    assert_eq!((top[0].width_half(), top[0].height_half()), (2, 4));
    let bottom = mesh.regular_quads(Layer::Opaque, Face::NegY);
    assert_eq!(bottom.len(), 1);
    assert_eq!((bottom[0].width_half(), bottom[0].height_half()), (2, 64));
    assert!(!bottom[0].is_half());
    for (face, x) in [(Face::PosX, 29), (Face::NegX, 34)] {
        let side = mesh.regular_quads(Layer::Opaque, face);
        assert_eq!(side.len(), 2);
        let edge = side.iter().find(|q| q.cell_half()[0] == x).unwrap();
        assert_eq!(edge.cell_half()[1], 1);
        assert_eq!(edge.width_half(), 1);
    }
    assert_eq!(mesh.wall_len(), 0);
    let bytes = encode(&mesh);
    assert_eq!(bytes[0], 4);
    assert_eq!(ChunkMesh::decode(&bytes).unwrap(), mesh);
    assert_eq!(ChunkMesh::decode_at_level(&bytes, 4).unwrap(), mesh);
    for level in [0, 3, 5, 9] {
        assert!(ChunkMesh::decode_at_level(&bytes, level).is_err());
    }
    let mut replay = ChunkMesh::new();
    mesher
        .mesh_refined_into(&input, &[changes[1], changes[0]], &mut replay)
        .unwrap();
    assert_eq!(bytes, encode(&replay));
}

#[test]
fn every_half_of_a_shared_face_obeys_opaque_and_fluid_culling() {
    let (tables, b) = palette();
    let mut cells = vec![b.air; PADDED_VOLUME];
    cells[padded_index(31, 8, 4)] = b.water;
    let input = input(&tables, &cells, None, 4);
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    // The neighbour's low-x half has stone, water, lava and air.
    let halo = [b.stone, b.air, b.water, b.air, b.lava, b.air, b.air, b.air];
    mesher
        .mesh_refined_into(&input, &[([32, 8, 4], halo)], &mut mesh)
        .unwrap();
    let walls = mesh.wall_quads(Layer::Fluid, Face::PosX);
    let visible = mesh.regular_quads(Layer::Fluid, Face::PosX);
    assert_eq!((walls.len(), visible.len()), (1, 1));
    assert_eq!(walls[0].cell_half(), [63, 16, 8]);
    assert_eq!(visible[0].cell_half(), [63, 17, 8]);
    for q in [walls[0], visible[0]] {
        assert_eq!((q.width_half(), q.height_half()), (1, 2));
    }
    assert_eq!(ChunkMesh::decode(&encode(&mesh)).unwrap(), mesh);
    // Whole cell bounds would accept this wall half a cell in from the boundary.
    let i = mesh.layer(Layer::Fluid).walls(Face::PosX).start;
    mesh.quads[i] = cp_core::quad::PackedQuad::new_half(
        [62, 16, 8],
        1,
        2,
        Face::PosX,
        mesh.quads[i].material(),
        0,
        false,
    )
    .unwrap();
    assert!(matches!(
        ChunkMesh::decode(&encode(&mesh)),
        Err(crate::MeshDecodeError::WallOffBoundary { .. })
    ));
}

#[test]
fn split_cells_cannot_hide_unknown_states_or_invalid_coordinates() {
    let (tables, b) = palette();
    let cells = vec![b.air; PADDED_VOLUME];
    let input = input(&tables, &cells, None, 4);
    let mut mesher = Mesher::new();
    let mut mesh = ChunkMesh::new();
    let change = ([0; 3], [b.stone; 8]);
    assert!(matches!(
        mesher.mesh_refined_into(&MeshInput { level: 3, ..input }, &[change], &mut mesh),
        Err(crate::MeshError::RefinementLevel { level: 3 })
    ));
    assert!(
        mesher
            .mesh_refined_into(&input, &[change, change], &mut mesh)
            .is_err()
    );
    assert!(mesh.is_empty());
    for change in [
        ([5, 0, 2], [BlockStateId::UNCHANGED; 8]),
        ([-2, 0, 0], [b.stone; 8]),
    ] {
        assert!(
            mesher
                .mesh_refined_into(&input, &[change], &mut mesh)
                .is_err()
        );
        assert!(mesh.is_empty());
    }
}

/// Direct six-neighbour oracle. Compare every visible and every boundary
/// face, including partial joins across authorship, rotation and material.
#[test]
fn random_sparse_replacements_match_each_visible_half_face() {
    use cp_core::{block::BlockFlags, hash::Rng, math::IVec3};
    use std::collections::BTreeMap;

    let (tables, b) = palette();
    let mut rng = Rng::new(478, 1);
    let mix = b.everything();
    let mut next = || mix[rng.range_u32(0, mix.len() as u32) as usize];
    let mut coarse = vec![b.air; PADDED_VOLUME];
    let mut changes = Vec::new();
    let mut expanded = vec![b.air; 66 * 66 * 66];
    let index = |p: IVec3| (p.x + 1 + (p.z + 1) * 66 + (p.y + 1) * 66 * 66) as usize;
    for y in -1..33 {
        for z in -1..33 {
            for x in -1..33 {
                let p = IVec3::new(x, y, z);
                if (p - IVec3::splat(15)).abs().min_element() < 12 {
                    continue;
                }
                let state = next();
                coarse[padded_index(x, y, z)] = state;
                let octet = if (x + z - y) % 3 == 0 {
                    [state; 8]
                } else {
                    let octet = std::array::from_fn(|_| next());
                    changes.push((p.to_array().map(|d| d as i8), octet));
                    octet
                };
                for (i, &child) in octet.iter().enumerate() {
                    let at =
                        p * 2 + IVec3::new((i & 1) as i32, (i >> 2) as i32, ((i >> 1) & 1) as i32);
                    if at.min_element() >= -1 && at.max_element() <= 64 {
                        expanded[index(at)] = child;
                    }
                }
            }
        }
    }
    let mask = [0x5555_5555_5555_5555; 512];
    let input = input(&tables, &coarse, Some(&mask), 4);
    let mut mesh = ChunkMesh::new();
    Mesher::new()
        .mesh_refined_into(&input, &changes, &mut mesh)
        .unwrap();
    assert_eq!(ChunkMesh::decode(&encode(&mesh)).unwrap(), mesh);
    let mut actual = BTreeMap::new();
    for layer in Layer::ALL {
        let ranges = mesh.layer(layer);
        for slot in 0..crate::RANGES_PER_LAYER {
            for &q in &mesh.quads[ranges.slot(slot)] {
                let face = q.face();
                for du in 0..q.width_half() {
                    for dv in 0..q.height_half() {
                        let mut p = q.cell_half();
                        p[face.u_axis()] += du;
                        p[face.v_axis()] += dv;
                        let appearance =
                            (layer, slot >= 6, q.material(), q.uv_rot(), q.is_authored());
                        assert!(actual.insert((p, face.index()), appearance).is_none());
                    }
                }
            }
        }
    }
    for y in 0..64 {
        for z in 0..64 {
            for x in 0..64 {
                let p = IVec3::new(x, y, z);
                let a = expanded[index(p)].index();
                let render = &tables.render[a];
                let Some(layer) = Layer::of_class(render.class, 4) else {
                    continue;
                };
                for face in Face::ALL {
                    let q = p + face.normal();
                    // Whole transparent cells do not have an internal interface.
                    if p >> 1 == q >> 1 && ((x >> 1) + (z >> 1) - (y >> 1)) % 3 == 0 {
                        continue;
                    }
                    let b = expanded[index(q)].index();
                    let hidden = tables.flags[b].contains(BlockFlags::OPAQUE)
                        || (tables.cull_group[a] != 0
                            && tables.cull_group[a] == tables.cull_group[b]);
                    if hidden && q.min_element() >= 0 && q.max_element() < 64 {
                        continue;
                    }
                    let style = render.face(face);
                    let key = (p.to_array().map(|i| i as u8), face.index());
                    assert_eq!(
                        actual.remove(&key),
                        Some((layer, hidden, style.material, style.uv_rot, x & 2 == 0)),
                        "{key:?}"
                    );
                }
            }
        }
    }
    assert!(actual.is_empty());
}
