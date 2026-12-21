//! Camera preflight only. Gameplay queries still hit solid voxels alone.
//! Test the opaque, resting skin with the same pose and cuts as the renderer.
use super::{super::crown::xyz, *};
use cp_core::{ids::BlockStateId, math::Mat3};
use cp_worldgen::growth::VARIANTS;

fn basis(pose: Pose) -> Mat3 {
    Mat3::from_cols(
        pose.cell(IVec3::X).as_vec3(),
        Vec3::Y,
        pose.cell(IVec3::Z).as_vec3(),
    )
}

pub(in crate::universe) struct Sight<'a> {
    snapshot: &'a VoxelSnapshot,
    face: Face,
    data: Option<Data>,
    leaves: [BlockStateId; 4],
}

#[derive(Debug)]
pub(in crate::universe) enum Hit {
    Solid,
    Crown(f64),
}

impl<'a> Sight<'a> {
    pub(in crate::universe) fn new(
        source: &CubeSource,
        face: Face,
        snapshot: &'a VoxelSnapshot,
    ) -> Result<Self, Failure> {
        let p = source
            .palettes()
            .ok_or_else(|| failure("forest view requires a tree palette"))?
            .faces[face.index()];
        let data = match source {
            CubeSource::Land(land) if land.has_growth() => Some(Data::new(land.clone())?),
            _ => None,
        };
        Ok(Self {
            snapshot,
            face,
            data,
            leaves: [p.leaves, p.leaves_birch, p.leaves_cherry, p.leaves_spruce],
        })
    }

    /// Nearest surface in lattice space. Keep the voxel if the two coincide.
    pub(in crate::universe) fn cast(&self, from: DVec3, dir: DVec3, limit: f64) -> Option<Hit> {
        let voxel = self.snapshot.raycast(from, dir, limit);
        let mut nearest = voxel.map_or(limit, |v| v.distance);
        let mut hit = voxel.map(|v| {
            if self.leaves.contains(&v.state) {
                Hit::Crown(v.distance)
            } else {
                Hit::Solid
            }
        });
        let Some(data) = &self.data else { return hit };
        let f = self.face;
        let to = from + dir * nearest;
        let window = |i: usize| {
            let a = from[i].floor() as i32 - data.land.cube().grid_offset;
            let b = to[i].floor() as i32 - data.land.cube().grid_offset;
            // 12 m growth envelope plus the widest rotated shell.
            [a.min(b) - 20, a.max(b) + 21]
        };
        let ray = local(f, dir);
        for site in data
            .land
            .grown_trees_in(f, window(f.u_axis()), window(f.v_axis()))
        {
            let eye = local(f, from - site.root.as_dvec3() - DVec3::splat(0.5)) + 0.5 * Vec3::Y;
            let cut = data
                .trim(f, site, self.snapshot)
                .map(|t| Shape::grow(site.kind, &t));
            let shape = cut
                .as_ref()
                .unwrap_or(&data.book[site.kind * VARIANTS + site.variant]);
            // Move the ray into the template once. Reflection changes the
            // winding but keeps the distances in metres.
            let inverse = basis(site.pose).transpose();
            let p = inverse * eye;
            let d = inverse * ray;
            let end = p + d * nearest as f32;
            let pad = Vec3::splat(2.);
            let lo = p.min(end) - pad;
            let hi = p.max(end) + pad;
            if !shape
                .field
                .iter()
                .any(|b| (b.c + b.r).cmpge(lo).all() && (b.c - b.r).cmple(hi).all())
            {
                continue;
            }
            for tri in shape.full.as_chunks::<3>().0 {
                let [a, b, c] = tri.map(|i| xyz(&shape.vertices[i as usize]));
                if let Some(h) = intersect(p, d, a, b, c)
                    && f64::from(h) < nearest
                {
                    nearest = f64::from(h);
                    hit = Some(Hit::Crown(nearest));
                }
            }
        }
        hit
    }
}

// Two-sided ray intersection in the resting crown.
fn intersect(p: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e = b - a;
    let f = c - a;
    let n = d.cross(f);
    let det = n.dot(e);
    if det.abs() < 1e-9 {
        return None;
    }
    let q = p - a;
    let u = n.dot(q) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let r = q.cross(e);
    let v = d.dot(r) / det;
    let t = f.dot(r) / det;
    (v >= 0. && u + v <= 1. && t >= 0.).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::super::super::crown::birch_core;
    use super::*;

    #[test]
    fn birch_sprays_cover_the_whole_terminal_block() {
        let library = crate::universe::plants::grove::Library::load().unwrap();
        let mut missed = Vec::new();
        for (i, t) in library.templates[2].iter().enumerate() {
            let shape = Shape::grow(2, t);
            // Oblique to the lattice so a ray does not follow a mesh seam.
            let ray = Vec3::new(0.271, 0.419, 0.883);
            // Include the first sideways step at every fork. A covered
            // terminal alone can still leave a cross under the crown.
            let top = t.blocks.iter().map(|b| b.y).max().unwrap();
            for (j, &block) in t.blocks.iter().enumerate() {
                if block.y != top
                    && block.x == 0
                    && block.z == 0
                    && !t.lumps.iter().any(|tip| tip.support == j)
                {
                    continue;
                }
                for bits in 0..8 {
                    let corner = Vec3::from_array(
                        [1, 2, 4].map(|mask| if bits & mask == 0 { -0.5 } else { 0.5 }),
                    );
                    let p = block.as_vec3() + 0.5 * Vec3::Y + corner;
                    // Check both the full shell and the smaller opaque core.
                    for point in [xyz, birch_core] {
                        let hits = shape
                            .full
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .filter(|tri| {
                                let [a, b, c] = tri.map(|j| point(&shape.vertices[j as usize]));
                                intersect(p, ray, a, b, c).is_some()
                            })
                            .count();
                        if hits % 2 == 0 {
                            missed.push((i, block, bits));
                        }
                    }
                }
            }
        }
        assert!(missed.is_empty(), "exposed corners: {missed:?}");
    }

    #[test]
    fn birch_keeps_windows_overhead_and_exposes_the_upper_stem() {
        let library = crate::universe::plants::grove::Library::load().unwrap();
        for i in [0, 19] {
            let t = &library.templates[2][i];
            let shape = Shape::grow(2, t);
            let clear = |eye: Vec3, goal: Vec3| {
                !shape.full.as_chunks::<3>().0.iter().any(|tri| {
                    let [a, b, c] = tri.map(|j| xyz(&shape.vertices[j as usize]));
                    intersect(eye, goal - eye, a, b, c).is_some_and(|h| h < 1.)
                })
            };
            let top = t.blocks.iter().map(|b| b.y).max().unwrap();
            let visible = (top / 2 + 1..top)
                .filter(|&y| {
                    let stem = t.blocks.iter().find(|p| p.y == y).unwrap();
                    clear(Vec3::new(0., 1.7, 12.), stem.as_vec3() + 0.5 * Vec3::Y)
                })
                .count();
            assert!(visible >= 2, "template {i}: {visible} exposed upper logs");
            // Look past the stem at the near side of the crown. Each ray
            // stays in front of the trunk and reaches beyond the top.
            let mut gaps = 0;
            let eye = Vec3::new(0., 1.7, 2.);
            for x in -8..=8 {
                for z in 0..=8 {
                    let target = Vec3::new(x as f32 * 0.45, 24., 0.6 + z as f32 * 0.5);
                    gaps += usize::from(clear(eye, target));
                }
            }
            assert!(
                (15..145).contains(&gaps),
                "template {i}: {gaps} of 153 rays clear"
            );
        }
    }

    #[test]
    fn reflected_and_rotated_tips_stay_on_their_logs() {
        let p = IVec3::new(4, 12, -3);
        for seed in 0..64 {
            let (_, pose) = Pose::at(seed, p);
            let frame = basis(pose);
            let q = pose.cell(p).as_vec3();
            assert_eq!(frame * p.as_vec3(), q);
            assert_eq!(frame.transpose() * q, p.as_vec3());
        }
    }

    // At 60 m the mesh still has its full geometry. Count its orthographic
    // union above head height once per square metre, excluding rim and bushes.
    fn cover(data: &Data, x: i32, z: i32) -> (usize, [usize; 5], usize) {
        let window = |k| [k - 70, k + 70];
        let mut pixels = [false; 10000];
        let mut stems = [0; 5];
        let mut young = 0;
        let offset = data.land.cube().grid_offset;
        for site in data.land.grown_trees_in(Face::PosZ, window(x), window(z)) {
            let a = site.root.x - offset - x + 50;
            let b = site.root.y - offset - z + 50;
            if (0..100).contains(&a) && (0..100).contains(&b) {
                stems[site.kind] += 1;
                if site.kind < 4 && site.variant < VARIANTS / 3 {
                    young += 1;
                }
            }
            if site.kind == 4 {
                continue;
            }
            let shape = &data.book[site.kind * VARIANTS + site.variant];
            let axes = basis(site.pose);
            let points: Vec<_> = shape
                .vertices
                .iter()
                .map(|v| axes * xyz(v) + Vec3::new(a as f32, 0., b as f32))
                .collect();
            for tri in shape.full.as_chunks::<3>().0 {
                let [p, q, r] = tri.map(|i| points[i as usize]);
                let lo = p.min(q).min(r).ceil().as_ivec3().max(IVec3::ZERO);
                let hi = p.max(q).max(r).floor().as_ivec3().min(IVec3::splat(99));
                for j in lo.z..=hi.z {
                    for i in lo.x..=hi.x {
                        let origin = Vec3::new(i as f32, site.tree.buried as f32 + 1.7, j as f32);
                        if intersect(origin, Vec3::Y, p, q, r).is_some() {
                            pixels[(i + j * 100) as usize] = true;
                        }
                    }
                }
            }
        }
        (pixels.into_iter().filter(|v| *v).count(), stems, young)
    }

    #[test]
    #[allow(clippy::print_stdout)]
    fn closed_woods_have_a_canopy_and_keep_the_meadow_open() {
        let engine = Engine::new().unwrap();
        let (sys, id) = crate::universe::tests::home();
        let (CubeSource::Land(land), _) =
            crate::universe::generators::build(&sys, id, &engine).unwrap()
        else {
            panic!("expected land")
        };
        let data = Data::new(land).unwrap();
        // Six hectare windows along the pass bearing, then four high
        // forest and two stack forest interiors.
        let pass = (0..=5).map(|i| (-2438 - 68 * i, 1732 + 73 * i));
        let high = [(-3800, 4000), (-2600, -4400), (-2400, -4400), (1400, -3600)];
        let stack = [(800, -6800), (2600, -2200)];
        for (x, z) in pass.chain(high).chain(stack) {
            let (area, stems, young) = cover(&data, x, z);
            let total = stems.iter().sum::<usize>();
            println!(
                "({x},{z}) {area} m², {total} stems including {young} young and {} bushes",
                stems[4]
            );
            assert!(area >= 7000, "({x},{z}) {area} m²");
            assert!(stems[4] > 0 && young > 0);
        }
        // The start meadow is open. The valley and two sites straddling
        // forest clearings must retain their broken cover.
        assert_eq!(cover(&data, 789, -755).0, 0);
        for (x, z) in [(-894, 2616), (800, -6400), (3000, 4600)] {
            let (area, _, _) = cover(&data, x, z);
            assert!((1..7000).contains(&area), "({x},{z}) {area} m²");
        }
    }
}
