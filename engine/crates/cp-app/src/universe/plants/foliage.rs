//! A common batch for the live forest and the reference grove. Keep shadow casters
//! even outside the camera. The rim only travels with visible surfaces.
use super::{
    World, failure,
    grove::{Leaf, Rgb, Tree},
};
use crate::Failure;
mod clumps;
mod crown;
pub(in crate::universe) mod forest;
mod surface;

// Twenty single-channel tiles, four per brush: birch, oak, spruce, cherry
// and bush. Mips dim sparse marks without extra alpha.
fn paint() -> Vec<u8> {
    let mut ink = Vec::new();
    // Template kinds in brush order.
    for kind in [2, 0, 1, 3, 4] {
        for tile in clumps::painted(kind).tiles {
            ink.extend_from_slice(&tile);
            let mut size = 256;
            while size > 1 {
                let base = ink.len() - size * size;
                for y in (0..size).step_by(2) {
                    for x in (0..size).step_by(2) {
                        let k = base + y * size + x;
                        let sum = [k, k + 1, k + size, k + size + 1]
                            .into_iter()
                            .map(|j| u16::from(ink[j]))
                            .sum::<u16>();
                        ink.push(((sum + 2) / 4) as u8);
                    }
                }
                size /= 2;
            }
        }
    }
    ink
}
use cp_core::face::Face;
use cp_core::math::{IVec3, Vec3};
use cp_render::{
    gpu::GpuContext,
    voxel::{TreeInstance, TreeMesh, VoxelRenderer, tree_bytes},
};
use cp_worldgen::growth::Template;

const LIMIT: u64 = 24_000_000;

// The capture is on +Z, facing +X. Keep all offsets small until the shader
// subtracts the integer camera anchor from the grove's lattice origin.
fn body(p: Vec3) -> Vec3 {
    Vec3::new(-p.z, -p.x, p.y)
}

pub(in crate::universe) fn clipped(tree: &Tree<'_>, present: impl Fn(IVec3) -> bool) -> Template {
    let t = tree.tree;
    let attached = t.connected(present);
    // A needle tier shares one continuous skirt around its axis. Invalidate
    // just that tier on a broken horizontal arm, and every tier above a cut.
    let tiers = matches!(tree.species.leaf, Leaf::Needle);
    let lumps = t
        .lumps
        .iter()
        .filter(|l| {
            attached[l.support]
                && (!tiers
                    || t.blocks
                        .iter()
                        .zip(&attached)
                        .all(|(p, live)| p.y != t.blocks[l.support].y || *live))
        })
        .copied()
        .collect();
    Template {
        buried: t.buried,
        blocks: t.blocks.clone(),
        lumps,
    }
}

fn anchor(origin: IVec3, [r, g, b]: Rgb, face: Option<Face>) -> [f32; 4] {
    [
        origin.x,
        origin.y,
        origin.z,
        i32::from_le_bytes([r, g, b, face.map_or(0, |f| f as u8 + 1)]),
    ]
    .map(|i| f32::from_bits(i as u32))
}

mod batch;
#[cfg(test)]
mod reference;
use batch::{Atlas, Batch, Placement};
use cp_render::voxel::{TreeBatch, TreeDraw};
use crown::Shape;

pub(in crate::universe) fn upload(
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    home: &World,
    origin: IVec3,
    trees: &[Tree<'_>],
) -> Result<(), Failure> {
    upload_at(renderer, gpu, home, origin, trees, Vec3::Y * 1.7)
}

// Fixed capture and solo share the live surface, material and distance rules.
// The trees in a capture have already been checked against the wood snapshot.
pub(in crate::universe) fn upload_at(
    renderer: &mut VoxelRenderer,
    gpu: &GpuContext,
    home: &World,
    origin: IVec3,
    trees: &[Tree<'_>],
    eye: Vec3,
) -> Result<(), Failure> {
    let (book, sites) = batch::capture(trees, origin, eye);
    let atlas = Atlas::from_shapes(&book);
    let batch = Batch::pack(&book, sites, |_, _| cp_stream::FadeCmd::Full)?;
    renderer
        .prepare_trees(gpu, atlas.mesh(), &paint())
        .map_err(failure)?;
    renderer
        .update_trees(gpu, home.object, 0., batch.view())
        .map_err(failure)?;
    log::info!(
        "Crown buffers: {} bytes, {:?} field lobes and {} cards",
        batch.bytes,
        batch.counts,
        batch.rim
    );
    Ok(())
}
