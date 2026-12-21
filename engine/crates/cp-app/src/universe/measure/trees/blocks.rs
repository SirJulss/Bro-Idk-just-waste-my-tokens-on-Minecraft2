//! Reference for the cost pair. Sample the same closed cores as the instance
//! view at metre cell centres. The live leaf blocks supply their own cutouts.
use crate::universe::plants::{
    canopy::{Core, Skin},
    grove::Tree,
};
use cp_core::math::{IVec3, Vec2, Vec3};
use std::collections::BTreeMap;

/// The same broadleaf and spruce surfaces shared by all crowns in one capture.
pub(super) fn skins() -> [Skin; 2] {
    [Skin::new(false), Skin::new(true)]
}

/// Emit metre cells in the grove frame. Overlapping lobes can emit the same cell.
pub(super) fn fill(tree: &Tree<'_>, skins: &[Skin; 2], mut emit: impl FnMut(IVec3)) {
    let lumps = &tree.tree.lumps;
    if lumps.is_empty() {
        return;
    }
    let whole = lumps.iter().map(|l| tree.at(l.centre)).sum::<Vec3>() / lumps.len() as f32;
    let mut columns = BTreeMap::new();
    let mut vertices = Vec::new();
    for lump in lumps {
        let core = Core::new(tree, lump, whole, Vec3::Y * 1.7);
        let skin = &skins[usize::from(core.spruce)];
        columns.clear();
        vertices.clear();
        vertices.extend(skin.points.iter().map(|p| core.position(p.p)));
        // Intersect vertical rays with the top and bottom of the closed skin.
        for tri in skin.indices.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|i| vertices[i as usize]);
            let uv = |p: Vec3| Vec2::new(p.x, p.z);
            let u = uv(b - a);
            let v = uv(c - a);
            let area = u.perp_dot(v);
            if area.abs() < 1e-8 {
                continue;
            }
            // The grove's horizontal origin lies at the centre of the root cell.
            let lo = a.min(b).min(c).ceil().as_ivec3();
            let hi = a.max(b).max(c).floor().as_ivec3();
            for z in lo.z..=hi.z {
                for x in lo.x..=hi.x {
                    let q = Vec2::new(x as f32, z as f32) - uv(a);
                    let s = q.perp_dot(v) / area;
                    let t = u.perp_dot(q) / area;
                    if s >= 0. && t >= 0. && s + t <= 1. {
                        let y = a.y + s * (b.y - a.y) + t * (c.y - a.y);
                        let (bottom, top) = columns.entry((x, z)).or_insert((y, y));
                        *bottom = bottom.min(y);
                        *top = top.max(y);
                    }
                }
            }
        }
        // Fill each lobe separately so gaps between whorls stay open.
        for (&(x, z), &(bottom, top)) in &columns {
            for y in (bottom - 0.5).ceil() as i32..=(top - 0.5).floor() as i32 {
                emit(IVec3::new(x, y, z));
            }
        }
    }
}
