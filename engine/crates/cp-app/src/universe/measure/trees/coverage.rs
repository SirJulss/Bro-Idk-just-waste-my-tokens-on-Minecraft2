//! Project the two foliage footprints from the measurement eye. Count each
//! covered sample once, before terrain occlusion, wind and material cutouts.
//! Uncut leaf cards give an upper bound on the extra fringe around the cores.
use super::*;
use crate::universe::plants::canopy::{Core, Skin, visible};
use cp_core::{
    det,
    math::{Vec2, Vec3},
};

const W: usize = 320;
const H: usize = 180;
const BLOCK: u8 = 1;
const CORE: u8 = 2;
const CARD: u8 = 4;

fn triangle(mask: &mut [u8], bit: u8, [a, b, c]: [Vec2; 3]) {
    let area = (b - a).perp_dot(c - a);
    if area == 0. {
        return;
    }
    let lo = a.min(b).min(c).floor().as_uvec2();
    let hi = a.max(b).max(c).ceil().as_uvec2();
    for y in lo.y as usize..H.min(hi.y as usize) {
        for x in lo.x as usize..W.min(hi.x as usize) {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - a;
            let u = p.perp_dot(c - a) / area;
            let v = (b - a).perp_dot(p) / area;
            if u >= 0. && v >= 0. && u + v <= 1. {
                mask[y * W + x] |= bit;
            }
        }
    }
}

#[expect(
    clippy::print_stdout,
    reason = "report the CPU control alongside the cost pair"
)]
pub(super) fn check(
    trees: &[Tree<'_>],
    origin: IVec3,
    blocks: &[CellEdit],
    palette: TerrainPalette,
    sample: &RouteSample,
    cube: &CubeDef,
    counts: Counts,
) {
    let eye = (cube.body_to_lattice(sample.camera.position) - origin.as_dvec3()).as_vec3();
    let local_eye = Vec3::new(0.5 - eye.y, eye.z, 0.5 - eye.x);
    let ray = |p: Vec3| Vec3::new(0.5 - p.z, 0.5 - p.x, p.y) - eye;
    let focal = H as f32 * 0.5 / det::tan(sample.camera.fov_y as f32 * 0.5);
    let rotation = sample.camera.orientation.conjugate().as_quat();
    let project = |offset: Vec3| {
        let p = rotation * offset;
        assert!(p.z < -0.1, "the forest must be beyond the near plane");
        Vec2::new(W as f32, H as f32) * 0.5 - p.truncate() * (focal / p.z)
    };
    let mut mask = vec![0u8; W * H];
    let quad = |mask: &mut [u8], bit, p: Vec3, u: Vec3, v: Vec3| {
        let [a, b, c, d] = [p - u - v, p + u - v, p + u + v, p - u + v].map(project);
        triangle(mask, bit, [a, b, c]);
        triangle(mask, bit, [a, c, d]);
    };
    let leaves = foliage_states(palette);
    for edit in blocks.iter().filter(|e| leaves.contains(&e.state)) {
        let p = (edit.cell - origin).as_vec3() + Vec3::splat(0.5) - eye;
        for face in Face::ALL {
            let normal = face.normal().as_vec3();
            if p.dot(normal) < -0.5 {
                let u = face.u_dir().as_vec3() * 0.5;
                let v = face.v_dir().as_vec3() * 0.5;
                quad(&mut mask, BLOCK, p + normal * 0.5, u, v);
            }
        }
    }
    let skins = [Skin::new(false), Skin::new(true)];
    let mut cards = 0;
    let mut bodies = 0;
    for tree in trees {
        for l in &tree.tree.lumps {
            bodies += 1;
            let core = Core::new(tree, l, tree.root, local_eye);
            let skin = &skins[usize::from(core.spruce)];
            let vertices: Vec<_> = skin
                .points
                .iter()
                .map(|v| project(ray(core.position(v.p))))
                .collect();
            for tri in skin.indices.as_chunks::<3>().0 {
                triangle(&mut mask, CORE, tri.map(|i| vertices[i as usize]));
            }
            if !visible(tree.at(l.centre) - local_eye, l) {
                continue;
            }
            core.shell(tree, l, skin, |v, turn, length, width| {
                cards += 1;
                let p = ray(v.p);
                let right = p.cross(Vec3::Z).normalize();
                let up = right.cross(p).normalize();
                let (s, c) = det::sin_cos(turn);
                let u = (right * c + up * s) * (0.5 * length * width);
                let v = (right * s - up * c) * (0.5 * length);
                quad(&mut mask, CARD, p, u, v);
            });
        }
    }
    let count = |bits| mask.iter().filter(|&&m| m & bits != 0).count();
    let blocks = count(BLOCK);
    let cores = count(CORE);
    let union = count(BLOCK | CORE);
    let common = blocks + cores - union;
    println!(
        "{counts:?}, {bodies} cores, {cards} cards\nProjected canopy ({W} × {H}): {blocks} block, {cores} core, {} core + uncut cards, {common}/{union} overlap",
        count(CORE | CARD)
    );
    // Equal totals alone could pass for trees planted on opposite sides.
    assert!(cores > W * H / 4 && blocks.abs_diff(cores) <= W * H / 20);
    assert!(common * 5 >= union * 4);
}
