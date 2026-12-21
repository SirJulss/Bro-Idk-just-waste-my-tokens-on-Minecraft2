//! Closed crowns in the same trunk-local frame as the supporting metre cells.
use super::*;

use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) struct Bud {
    pub c: Vec3,
    pub r: Vec3,
    pub support: usize,
}

// Match the maximum near-field inset of the opaque birch in vs_tree.
#[cfg(test)]
pub(super) fn birch_core(v: &[f32; 8]) -> Vec3 {
    xyz(v) - Vec3::new(v[4], v[5], v[6]) * 0.06
}

// Keep the ownership of a terminal even where its shoulder extends back to
// cover a square elbow. Rebuild only from surviving tips after a wood edit.
pub(super) fn field(kind: usize, t: &Template) -> Vec<Bud> {
    let mut buds = Vec::new();
    for tip in &t.lumps {
        let c = tip.centre.as_vec3();
        let r = tip.radii.as_vec3();
        let support = tip.support;
        if kind == 1 {
            let span = 1.04 + 0.88 * r.x;
            if tip.leader {
                buds.push(Bud {
                    c: c + 0.42 * Vec3::Y,
                    r: Vec3::new(1.43, 2.04, 1.43),
                    support,
                });
                continue;
            }
            // Stagger the drooping shoulders around each whorl. The inner
            // dome intersects the leader even on the shortest recessed tier.
            let h = 0.84 + 0.064 * span;
            let inner = 0.66 * span;
            buds.push(Bud {
                c,
                r: Vec3::new(inner, 1.16 * h, inner),
                support,
            });
            let phase = (tip.seed >> 40) as f32 * (std::f32::consts::TAU / 16777216.);
            for k in 0..6 {
                let (s, u) = (phase + std::f32::consts::TAU * k as f32 / 6.).sin_cos();
                let drop = 0.66 + 0.29 * (phase + k as f32 * 1.9).sin();
                let axis = Vec3::new(u, 0., s);
                let radius = 0.42 * span;
                buds.push(Bud {
                    c: c + 0.69 * span * axis - drop * h * Vec3::Y,
                    r: Vec3::new(radius, 0.82 * h, radius),
                    support,
                });
            }
            continue;
        }
        let arm = c.with_y(0.);
        let (p, r) = match kind {
            0 => (
                c - 0.32 * Vec3::Y,
                (r * Vec3::new(1.33, 1.23, 1.36)).max(Vec3::new(2., 1.62, 2.)),
            ),
            2 if tip.leader => {
                let rise = 0.55 * r.y;
                (
                    Vec3::new(0.71 * c.x, c.y + rise, 0.19 * r.z),
                    Vec3::new(r.x, r.y - rise, r.z),
                )
            }
            // Recover scale from each arm's own growth radius so pruning
            // the leader cannot shorten the remaining shoots.
            2 if c.z > 0. => {
                // Both fans wrap the fork. The deeper one hangs behind
                // the stem, leaving a window under the front sprays.
                let right = c.x > 0.;
                let h = r.y / 0.17;
                let (centre, radii) = if right {
                    (
                        Vec3::new(0.09 * c.x, 0.510 * h, 1.0),
                        Vec3::new(0.93 * r.y, 0.163 * h, 1.34),
                    )
                } else {
                    (
                        Vec3::new(0.15 * c.x, 0.502 * h, -2.04),
                        Vec3::new(0.16 * h, 0.169 * h, 1.80),
                    )
                };
                buds.push(Bud {
                    c: centre,
                    r: radii,
                    support,
                });
                let level = if right { 0.506 } else { 0.499 };
                (Vec3::new(c.x, level * h, 0.34), r.with_y(0.16 * h))
            }
            2 => {
                // Alternate shoulders above the fans. Each flush
                // stays on its own log when the tree is clipped.
                let height = r.y / 0.18;
                let (x, y, z) = if c.x > 0. {
                    (0.142, 0.700, 0.0)
                } else {
                    (-0.158, 0.786, -0.104)
                };
                buds.push(Bud {
                    c: Vec3::new(x, y, z) * height,
                    r: Vec3::new(0.113, 0.122, 0.118) * height,
                    support,
                });
                (
                    Vec3::new(c.x * 0.76, c.y.max(0.51 * height), c.z),
                    r.with_y(0.91 * r.y),
                )
            }
            3 => (
                c,
                (r * Vec3::new(1.29, 1.17, 1.30)).max(Vec3::new(1.91, 1.48, 1.89)),
            ),
            _ => (c, r.max(Vec3::new(1.39, 1.14, 1.34))),
        };
        buds.push(Bud { c: p, r, support });
        if kind == 0 && arm.length_squared() > 14. {
            // A mature oak spreads sideways at a fork. Keep the two
            // lower shoulders on that tip so both leave with the branch.
            let tangent = arm.cross(Vec3::Y).normalize();
            for sign in [-1., 1.] {
                let offset = tangent * sign * (0.66 * r.x.max(r.z)) - 0.09 * arm;
                buds.push(Bud {
                    c: p + offset - Vec3::Y * (0.39 * r.y),
                    r: r * Vec3::new(0.78, 0.84, 0.79),
                    support,
                });
            }
        }
        // Do not fill the climbing window around the lower bole.
        if kind == 0 || kind == 3 {
            let bough = (arm.length() / 2.1).ceil() as usize;
            for k in 1..bough {
                let centre = p - arm * (k as f32 / bough as f32);
                if buds
                    .iter()
                    .any(|b| ((b.c - centre) / b.r).length_squared() < 0.53)
                {
                    continue;
                }
                let size = if kind == 0 { 1.88 } else { 1.43 };
                buds.push(Bud {
                    c: centre,
                    r: Vec3::new(size, size * 0.83, size),
                    support,
                });
            }
        }
    }
    buds
}

fn birch_profile(p: Vec3, n: Vec3, tip: Bud) -> Vec3 {
    // Leave the terminal block inside the solid part
    // of the shoot. Only the new growth narrows.
    let taper = ((p.y - tip.c.y + 1.10 * tip.r.y) / (2.10 * tip.r.y)).clamp(0., 1.);
    let wave = (p.x * 2.1 + p.z * 1.3).sin() * (p.z * 2.2 - p.y).cos();
    let h = tip.c.y + tip.r.y;
    // Stagger the valleys between the two fans and their shoulders.
    // The front remains full around the forks.
    let waist = if p.x > 0. { 0.622 } else { 0.671 };
    let pinch = (1. - ((p.y / h - waist) / 0.105).powi(2)).max(0.);
    let mut q = p - (p - tip.c).with_y(0.) * (0.81 * taper * taper * taper);
    q.x *= 1.015 - 0.34 * pinch * pinch;
    q.x += 0.03 * h * taper * taper;
    q.y += 0.055 * p.x * pinch;
    q.z -= 0.17 * q.z.min(0.) * pinch;
    // The lower side and rear sprays hang further on young trees.
    // Preserve the window in front of the stem and the upper forks.
    let age = ((h - 14.75) / 7.).clamp(0., 1.);
    let skirt = ((0.465 - p.y / h) / 0.12).clamp(0., 1.);
    let outer = ((p.x.abs() - 0.94) / 1.15).max(-p.z - 0.6).clamp(0., 1.);
    let drop = h * (0.122 - 0.061 * age) * skirt * outer;
    q.y -= drop;
    q.z -= 0.22 * drop * q.z.max(0.);
    q + 0.13 * wave * n
}

#[derive(Default)]
pub(super) struct Shape {
    pub field: Vec<Bud>,
    // Trunk-local position, packed contraction, soft normal, then the
    // branch index with the contracted normal in the fractional bits.
    pub vertices: Vec<[f32; 8]>,
    pub full: Vec<u32>,
    pub coarse: Vec<u32>,
}

pub(super) fn xyz(v: &[f32; 8]) -> Vec3 {
    Vec3::new(v[0], v[1], v[2])
}

impl Shape {
    pub fn grow(kind: usize, t: &Template) -> Self {
        let step = [1.01, 0.94, 0.94, 0.86, 0.64][kind];
        let field = field(kind, t);
        let lobes: Vec<_> = field.iter().map(|b| (b.c, b.r)).collect();
        let mut shape = Self {
            field,
            ..Self::default()
        };
        if lobes.is_empty() {
            return shape;
        }
        let birch_tip = if kind == 2 {
            t.lumps
                .iter()
                .find(|l| l.leader)
                .and_then(|tip| shape.field.iter().find(|b| b.support == tip.support))
                .copied()
        } else {
            None
        };
        let mut unique = BTreeMap::new();
        for tri in surface::mesh(&lobes, step) {
            for (p, n) in tri {
                let index = *unique
                    .entry(p.to_array().map(f32::to_bits))
                    .or_insert_with(|| {
                        let i = shape.vertices.len() as u32;
                        let owner = lobes
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, (c, r))| ((p - *c) / *r).length_squared().to_bits())
                            .expect("nonempty field")
                            .0;
                        // Exact differences in 1/32 m let coincident vertices
                        // reach the same point before dropping collapsed faces.
                        let point = if let Some(tip) = birch_tip {
                            birch_profile(p, n, tip)
                        } else {
                            p
                        };
                        let q = (point * 32.).round() / 32.;
                        shape
                            .vertices
                            .push([q.x, q.y, q.z, 0., n.x, n.y, n.z, owner as f32]);
                        i
                    });
                shape.full.push(index);
            }
        }
        let mut cell = Vec3::splat(1.96 * step);
        if let Some(tip) = birch_tip {
            // Keep the shoulder bands proportional to tree height.
            cell.y = (tip.c.y + tip.r.y) / 12.;
        }
        shape.contract(cell, kind == 2);
        shape
    }

    fn contract(&mut self, spacing: Vec3, birch: bool) {
        let mut cells = BTreeMap::<_, Vec<usize>>::new();
        for (i, v) in self.vertices.iter().enumerate() {
            let mut cell = xyz(v) / spacing;
            // Keep each side's valley in a separate band from its shoulder.
            // Coarsen only the hanging ends, retaining the shoulder rows.
            if birch && cell.y < 5. {
                cell.y = 5. + (cell.y - 5.) * 0.41;
            }
            if birch && cell.x < 0. {
                cell.y += 0.5;
            }
            cells
                .entry(cell.floor().as_ivec3().to_array())
                .or_default()
                .push(i);
        }
        let mut remap = vec![0; self.vertices.len()];
        for ids in cells.values() {
            let mut avg =
                ids.iter().map(|&i| xyz(&self.vertices[i])).sum::<Vec3>() / ids.len() as f32;
            if birch {
                // Prefer an existing outer vertex to keep both the lobe
                // and the cover over the square log corners after collapse.
                let outward = ids
                    .iter()
                    .map(|&i| {
                        let v = &self.vertices[i];
                        Vec3::new(v[4], v[5], v[6])
                    })
                    .sum::<Vec3>();
                avg += 0.62 * outward.normalize_or_zero();
            }
            let &parent = ids
                .iter()
                .min_by_key(|&&i| xyz(&self.vertices[i]).distance_squared(avg).to_bits())
                .expect("occupied cell");
            let goal = xyz(&self.vertices[parent]);
            // Same octahedral wrap as the normal buffer. Every contracted
            // triangle already has its final shading before the index swap.
            let v = self.vertices[parent];
            let normal = Vec3::new(v[4], v[5], v[6]);
            let unit = normal / normal.abs().element_sum();
            let [x, y] = if unit.z >= 0. {
                [unit.x, unit.y]
            } else {
                [
                    (1. - unit.y.abs()) * unit.x.signum(),
                    (1. - unit.x.abs()) * unit.y.signum(),
                ]
            };
            let [u, v] = [x, y].map(|n| ((n + 1.) * 63.5).round());
            let packed = (u + 128. * v) / 16384.;
            for &i in ids {
                let v = &mut self.vertices[i];
                v[7] += packed;
                let d = ((goal - xyz(v)) * 32.).as_ivec3().to_array();
                v[3] = d
                    .into_iter()
                    .fold(0u32, |bits, n| bits * 256 + (n + 128) as u32)
                    as f32;
                remap[i] = parent as u32;
            }
        }
        for tri in self.full.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|i| remap[i as usize]);
            if a != b && b != c && a != c {
                self.coarse.extend([a, b, c]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::grove::Library;
    use super::*;
    use std::collections::BTreeSet;

    // Each connected shell has to physically surround a supporting wood
    // block. Merely storing an index to a nearby branch would not prove it.
    fn attached(shape: &Shape, tree: &Template) -> bool {
        let mut neighbours = vec![Vec::new(); shape.vertices.len()];
        for &[a, b, c] in shape.full.as_chunks::<3>().0 {
            for (i, j) in [(a, b), (b, c), (c, a)] {
                neighbours[i as usize].push(j as usize);
            }
        }
        let mut label = vec![usize::MAX; neighbours.len()];
        for first in 0..label.len() {
            if label[first] != usize::MAX {
                continue;
            }
            let mut queue = vec![first];
            while let Some(i) = queue.pop() {
                if label[i] != usize::MAX {
                    continue;
                }
                label[i] = first;
                queue.extend(&neighbours[i]);
            }
            let hit = tree.lumps.iter().any(|tip| {
                let p = tree.blocks[tip.support].as_vec3() + Vec3::Y * 0.5;
                let ray = Vec3::new(0.137, 0.731, 0.443);
                let mut hits = 0;
                for tri in shape.full.as_chunks::<3>().0 {
                    if label[tri[0] as usize] != first {
                        continue;
                    }
                    let [a, b, c] = tri.map(|k| xyz(&shape.vertices[k as usize]));
                    let u = b - a;
                    let v = c - a;
                    let n = ray.cross(v);
                    let det = n.dot(u);
                    if det.abs() < 1e-8 {
                        continue;
                    }
                    let q = (p - a).cross(u);
                    let s = (p - a).dot(n) / det;
                    let t = ray.dot(q) / det;
                    if s >= 0. && t >= 0. && s + t <= 1. && v.dot(q) / det > 0. {
                        hits += 1;
                    }
                }
                hits % 2 == 1
            });
            if !hit {
                return false;
            }
        }
        true
    }

    #[test]
    fn no_disconnected_cloud_or_unmatched_distance_triangle() {
        let lib = Library::load().unwrap();
        for (kind, templates) in lib.templates.iter().enumerate() {
            for (variant, t) in templates.iter().enumerate() {
                let a = Shape::grow(kind, t);
                assert!(attached(&a, t), "{kind} / {variant}");
                let end = |i: u32| {
                    let v = &a.vertices[i as usize];
                    let d = v[3] as u32;
                    let shift = [16, 8, 0].map(|s| ((d >> s) & 255) as i32 - 128);
                    let to = (xyz(v) * 32.).as_ivec3() + IVec3::from_array(shift);
                    (to.to_array(), v[7].fract().to_bits())
                };
                let collapsed = a
                    .full
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|tri| tri.map(end))
                    .filter(|[a, b, c]| a != b && a != c && b != c);
                let coarse = a.coarse.as_chunks::<3>().0.iter().map(|tri| tri.map(end));
                assert!(collapsed.eq(coarse), "{kind} / {variant}");
            }
        }
    }

    #[test]
    fn growth_is_repeatable_and_every_edge_closes() {
        let lib = Library::load().unwrap();
        for (kind, templates) in lib.templates.iter().enumerate() {
            for t in templates {
                let a = Shape::grow(kind, t);
                assert!(!a.full.is_empty());
                assert!(a.coarse.len() < a.full.len());
                let b = Shape::grow(kind, t);
                assert_eq!(a.vertices, b.vertices);
                assert_eq!(a.full, b.full);
                assert_eq!(a.coarse, b.coarse);
                let mut edges = BTreeSet::new();
                for &[i, j, k] in a.full.as_chunks::<3>().0 {
                    for edge in [(i, j), (j, k), (k, i)] {
                        assert!(edges.insert(edge));
                    }
                }
                assert!(edges.iter().all(|&(i, j)| edges.contains(&(j, i))));
                for v in &a.vertices {
                    assert!(v.iter().all(|x| x.is_finite()));
                    assert!(a.field[v[7] as usize].support < t.blocks.len());
                }
            }
        }
    }
}
