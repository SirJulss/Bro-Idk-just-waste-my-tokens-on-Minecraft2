//! Crown geometry in local metres. The same wood and supports feed all four studies.
use super::{Kind, Method, Tree, Vec2, Vec3, canopy, ramp, surface};
use cp_core::{hash::Rng, math::IVec3};
use std::f32::consts::{PI, TAU};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Paint {
    Bark,
    Flat,
    Inner,
    Soft,
    Cut(usize),
    Grass,
    Bloom(bool),
}

#[derive(Clone, Copy)]
pub(super) struct Vertex {
    pub p: Vec3,
    pub n: Vec3,
    pub uv: Vec2,
}

impl Vertex {
    fn new(p: Vec3, n: Vec3) -> Self {
        Self {
            p,
            n,
            uv: Vec2::ZERO,
        }
    }
    pub fn mix(self, b: Self, t: f32) -> Self {
        Self {
            p: self.p.lerp(b.p, t),
            n: self.n.lerp(b.n, t),
            uv: self.uv.lerp(b.uv, t),
        }
    }
}

pub(super) type Face = [Vertex; 3];

#[derive(Default, Clone, Copy)]
pub(super) struct Counts {
    pub instances: usize,
    pub triangles: usize,
    pub cards: usize,
    pub bytes: usize,
}

#[derive(Default)]
pub(super) struct Model {
    pub faces: Vec<(Face, Paint)>,
    pub supports: Vec<usize>,
    cores: usize,
    cards: usize,
    mesh_indices: usize,
    wood_end: usize,
}

impl Model {
    pub fn counts(&self) -> Counts {
        let instances = self.cores + self.cards;
        // Assume 32-byte vertices and 16-bit indices for the unique envelope.
        // Shared primitives, textures and log cells are outside the per-tree budget.
        let mesh = if self.mesh_indices == 0 {
            0
        } else {
            (self.mesh_indices / 6 + 2) * 32 + self.mesh_indices * 2
        };
        Counts {
            instances,
            cards: self.cards,
            triangles: self.faces.len() - self.wood_end,
            bytes: 64 * instances + mesh,
        }
    }

    #[cfg(test)]
    pub fn wood(&self) -> Vec<[Vec3; 3]> {
        self.faces[..self.wood_end]
            .iter()
            .map(|(f, _)| f.map(|v| v.p))
            .collect()
    }

    fn quad(&mut self, [a, b, c, d]: [Vertex; 4], paint: Paint) {
        self.faces.push(([a, b, c], paint));
        self.faces.push(([a, c, d], paint));
    }

    fn logs(&mut self, tree: Tree<'_>, live: &[bool]) {
        let blocks = &tree.tree.blocks;
        for (i, &cell) in blocks.iter().enumerate() {
            if !live[i] || cell.y < tree.burial() {
                continue;
            }
            let centre = tree.root + tree.pose.cell(cell).as_vec3() + 0.5 * Vec3::Y;
            for axis in [IVec3::X, IVec3::Y, IVec3::Z] {
                for step in [axis, -axis] {
                    if blocks
                        .iter()
                        .zip(live)
                        .any(|(&q, &on)| on && q == cell + step)
                    {
                        continue;
                    }
                    let n = tree.pose.cell(step).as_vec3();
                    let a = Vec3::new(n.z, n.x, n.y);
                    let b = n.cross(a);
                    self.quad(
                        [-a - b, a - b, a + b, -a + b]
                            .map(|v| Vertex::new(centre + 0.5 * (n + v), n)),
                        Paint::Bark,
                    );
                }
            }
        }
        self.wood_end = self.faces.len();
    }

    fn card(&mut self, id: usize, base: Vec3, u: Vec3, v: Vec3, normal: impl Fn(Vec3) -> Vec3) {
        self.cards += 1;
        self.quad(
            [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y].map(|uv| {
                let p = base + u * (uv.x - 0.5) + v * uv.y;
                Vertex {
                    p,
                    n: normal(p),
                    uv,
                }
            }),
            Paint::Cut(id % 4),
        );
    }
}

#[derive(Clone, Copy)]
struct Lobe {
    leader: bool,
    c: Vec3,
    r: Vec3,
    root: Vec3,
    seed: u64,
    kind: Kind,
}

fn radial(a: f32) -> Vec3 {
    Vec3::new(a.cos(), 0., a.sin())
}

impl Lobe {
    // Smooth normals span both the local tuft and the overall tree.
    fn normal(self, p: Vec3, centre: Vec3) -> Vec3 {
        let local = (p - self.c) / self.r;
        let outer = ((p - centre)
            * self.kind.pick(
                Vec3::new(1., 0.52, 1.),
                Vec3::new(1., 1.4, 1.),
                Vec3::new(1., 0.14, 1.),
            ))
        .normalize_or_zero();
        (local.normalize_or_zero() + outer * self.kind.pick(0.74, 0.82, 0.49)).normalize_or_zero()
    }

    fn core(self, model: &mut Model, centre: Vec3, d: f32, inner: bool) {
        let far = d > 95.;
        let (sides, rings) = if far {
            (8, 4)
        } else if inner {
            (10, 5)
        } else {
            (14, 6)
        };
        let phase = (self.seed >> 40) as f32 * (TAU / 16777216.);
        let scale = if inner && !self.leader {
            0.84 + 0.16 * ramp(45., 130., d)
        } else {
            1.
        };
        let at = |i: usize, j: usize| {
            let a = TAU * (i % sides) as f32 / sides as f32 + phase + 0.18 * (j % 2) as f32;
            let (s, y) = (PI * j as f32 / rings as f32).sin_cos();
            let shape = 1.
                + 0.106 * (a * 3. + phase).cos()
                + 0.065 * (a * 5. + y * 4.).sin()
                + 0.046 * (a * 7. - phase).sin();
            let v = if j == 0 {
                Vec3::Y
            } else if j == rings {
                -Vec3::Y
            } else {
                let mut v =
                    radial(a) * s * shape + Vec3::Y * (y + 0.11 * (a * 4. + phase + y * 2.).sin());
                if self.leader {
                    v *= Vec3::new(1. - 0.52 * y, 1., 1. - 0.52 * y);
                } else if self.kind == Kind::Spruce {
                    v.y -= 0.74 * s * s * shape;
                    v *= Vec3::new(1. - 0.21 * y, 1., 1. - 0.21 * y);
                }
                v
            };
            let p = self.c + scale * self.r * v;
            Vertex::new(p, self.normal(p, centre))
        };
        let paint = if inner { Paint::Inner } else { Paint::Flat };
        for j in 0..rings {
            for i in 0..sides {
                let (a, b, c, e) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
                if j != 0 {
                    model.faces.push(([a, b, c], paint));
                }
                if j + 1 != rings {
                    model.faces.push(([a, c, e], paint));
                }
            }
        }
        model.cores += 1;
    }
}

// A fixed prefix of each spiral covers both the lit side and the underside.
fn spiral(i: usize, phase: f32) -> Vec3 {
    let y = 2. * (0.5 + i as f32 * 0.7548777).fract() - 1.;
    radial(i as f32 * 2.399963 + phase) * (1. - y * y).sqrt() + Vec3::Y * y
}

impl Lobe {
    fn clusters(self, m: &mut Model, centre: Vec3, count: usize) {
        let mut rng = Rng::new(self.seed, 420);
        let phase = rng.f32() * TAU;
        for i in 0..count {
            let q = if self.leader {
                0.64 * Vec3::Y + radial(i as f32 * 2.4)
            } else if self.kind == Kind::Spruce {
                radial(phase + i as f32 * 2.399963) + Vec3::Y * (0.62 * rng.f32() - 0.40)
            } else {
                spiral(i, phase)
            };
            let side = Vec3::Y.cross(q).normalize_or_zero();
            let tilt = (rng.f32() - 0.5) * 2.8;
            let u = side * tilt.cos() + q.cross(side) * tilt.sin();
            let tangent = q.cross(u);
            let (start, axis) = if self.leader {
                (q * 0.36, q * 0.56 - Vec3::Y * 1.16)
            } else if self.kind == Kind::Spruce {
                (q * 0.28, q * 0.84 - Vec3::Y * 0.93 + tangent * 0.69)
            } else {
                (q * 0.55 - tangent * 0.37, q * 0.49 + tangent * 1.04)
            };
            let root = self.c + self.r * start;
            let span = self.kind.pick(1.18, 1.22, 0.87) * (0.87 + rng.f32() * 0.33);
            m.card(i, root, u * self.r * span, self.r * axis, |p| {
                self.normal(p, centre)
            });
        }
    }

    // A folded, sagging fan opens from a block. Adjacent panels share the crease.
    // The fold and the arched midrib give a solid profile from below without a core.
    fn fans(self, m: &mut Model, centre: Vec3, count: usize, d: f32) {
        let mut rng = Rng::new(self.seed, 501);
        let phase = rng.f32() * TAU;
        for i in 0..count {
            let q = if self.leader {
                Vec3::Y * (0.28 + 0.81 * rng.f32()) + radial(i as f32 * 2.4) * 0.94
            } else if self.kind == Kind::Spruce {
                radial(phase + i as f32 * 2.399963) * (0.73 + 0.58 * rng.f32())
                    + Vec3::Y * (rng.f32() * 1.28 - 0.77)
            } else {
                spiral(i, phase) * (0.97 + 0.39 * rng.f32())
            };
            let tangent = Vec3::Y.cross(q).normalize_or_zero();
            let roll = (rng.f32() - 0.5) * 1.38;
            let side = tangent * roll.cos() + q.cross(tangent) * roll.sin();
            // Draped inner folds begin at the top face, turn just past the
            // block edge, then fall over its sides. The rest reach for light.
            let fold_back =
                self.kind == Kind::Spruce && (i % 4 == 0 || (self.leader && i % 2 == 0));
            let wrap = radial(phase + (i / if self.leader { 2 } else { 4 }) as f32 * 2.399963);
            let axis = if fold_back {
                wrap * 1.61 - Vec3::Y * 2.53
            } else {
                self.c - self.root + self.r * q
            };
            let sag = if self.leader || fold_back {
                0.
            } else {
                self.kind.pick(0.22, 0.31, 0.93) + rng.f32() * 0.33
            };
            let width = (0.84 + 0.44 * rng.f32())
                * self.kind.pick(1.06, 1.17, 0.72)
                * (1. + 0.34 * ramp(40., 140., d));
            let point = |u: f32, v: f32| {
                let s = u - 0.5;
                let arch = v * (1. - v) * 1.42 - sag * v * v - s.abs() * v * 0.62;
                let p = if fold_back {
                    let t = self.root.y.floor() + 0.99;
                    self.root.with_y(t)
                        + axis * v
                        + wrap * (2.15 * v * (1. - v) - s.abs() * 0.32 * v)
                        + Vec3::Y * (3.46 * v * (1. - v) - 0.25 * s.abs())
                        + Vec3::Y.cross(wrap) * s * (0.61 + 2.21 * v)
                } else {
                    self.root
                        + axis * v
                        + side * self.r * (s * width * (0.19 + v * 1.24))
                        + Vec3::Y * (arch * self.r.y)
                };
                Vertex {
                    p,
                    n: self.normal(p, centre),
                    uv: Vec2::new(u, v),
                }
            };
            let steps = if fold_back {
                3
            } else if d > 90. {
                1
            } else {
                2
            };
            for j in 0..steps {
                let v0 = j as f32 / steps as f32;
                let v1 = (j + 1) as f32 / steps as f32;
                for u in [0., 0.5] {
                    m.quad(
                        [
                            point(u, v0),
                            point(u + 0.5, v0),
                            point(u + 0.5, v1),
                            point(u, v1),
                        ],
                        Paint::Cut(i % 4),
                    );
                }
            }
            m.cards += 1;
        }
    }
}

// A tangent normal alone can also select a hidden valley between two
// lobes. Retain the stroke only if its tip actually extends into open sky.
fn open_ray(eye: Vec3, dir: Vec3, faces: &[[(Vec3, Vec3); 3]]) -> bool {
    !faces.iter().any(|&[(a, _), (b, _), (c, _)]| {
        let ab = b - a;
        let ac = c - a;
        let h = dir.cross(ac);
        let det = ab.dot(h);
        if det.abs() < 1e-7 {
            return false;
        }
        let s = eye - a;
        let u = s.dot(h) / det;
        if !(0. ..=1.).contains(&u) {
            return false;
        }
        let q = s.cross(ab);
        let v = dir.dot(q) / det;
        v >= 0. && u + v <= 1. && ac.dot(q) / det > 0.
    })
}

fn envelope(m: &mut Model, lobes: &[Lobe], eye: Vec3, centre: Vec3, d: f32) {
    let kind = lobes[0].kind;
    let step = kind.pick(0.56, 0.78, 0.58) * (1. + 0.48 * ramp(35., 135., d));
    let mut field = Vec::new();
    for l in lobes {
        if kind == Kind::Spruce && l.root.y >= 6. {
            // Stagger the outer tips so a whorl has scallops instead of a pancake.
            field.push((l.c, l.r * Vec3::new(0.66, 1.21, 0.66)));
            let phase = (l.seed >> 40) as f32 * (TAU / 16777216.);
            for k in 0..6 {
                let q = radial(phase + TAU * k as f32 / 6.);
                let drop = 0.81 + 0.33 * (phase + k as f32 * 1.9).sin();
                field.push((
                    l.c + l.r * (0.71 * q - drop * Vec3::Y),
                    l.r * Vec3::new(0.39, 0.72, 0.39),
                ));
            }
        } else {
            field.push((l.c, l.r));
        }
        // Join each support to the nearest already-grown lobe. Keep broad
        // windows below boughs rather than filling the crown's bounding box.
        if kind != Kind::Spruce && field.len() > 1 {
            let near = field[..field.len() - 1]
                .iter()
                .min_by(|a, b| {
                    l.c.distance_squared(a.0)
                        .total_cmp(&l.c.distance_squared(b.0))
                })
                .expect("previous shoot")
                .0;
            let steps = (near.distance(l.c) / 1.45).ceil() as usize;
            for k in 1..steps {
                field.push((
                    l.c.lerp(near, k as f32 / steps as f32),
                    Vec3::splat(kind.pick(1.12, 1.53, 1.)),
                ));
            }
        }
    }
    let faces = surface::mesh(&field, step);
    m.cores = 1;
    m.mesh_indices = faces.len() * 3;
    let mut rng = Rng::new(303, 614);
    for &f in &faces {
        let face = f.map(|(p, n)| {
            Vertex::new(
                p,
                n + 0.49 * ((p - centre) * Vec3::new(1., 0.61, 1.)).normalize_or_zero(),
            )
        });
        m.faces.push((face, Paint::Soft));
        if d > 95. {
            continue;
        }
        let p = (f[0].0 + f[1].0 + f[2].0) / 3.;
        let n = (f[0].1 + f[1].1 + f[2].1).normalize_or_zero();
        let view = (eye - p).normalize_or_zero();
        let dot = n.dot(view);
        if dot.abs() > 0.125 {
            continue;
        }
        let side = n.cross(view).normalize_or_zero();
        let size = step * (1.04 + 0.52 * rng.f32());
        let v = (n * (0.48 + 0.32 * rng.f32()) + side * (rng.f32() - 0.5)) * size;
        let id = rng.range_u32(0, 4) as usize;
        if open_ray(eye, p + v * 0.5 - eye, &faces) {
            let normal = (face[0].n + face[1].n + face[2].n).normalize_or_zero();
            m.card(id, p - v * 0.33, side * size, v, |_| normal);
        }
    }
}

pub(super) fn build(kind: Kind, t: Tree<'_>, method: Method, eye: Vec3) -> Model {
    grow(kind, t, method, eye, &vec![true; t.tree.blocks.len()])
}

pub(super) fn grow(kind: Kind, t: Tree<'_>, method: Method, eye: Vec3, live: &[bool]) -> Model {
    let mut m = Model::default();
    m.logs(t, live);
    let mut lobes = Vec::new();
    let mut area = 0.;
    let d = eye.with_y(0.).length();
    for l in &t.tree.lumps {
        let y = t.tree.blocks[l.support].y;
        let broken_tier = kind == Kind::Spruce
            && t.tree
                .blocks
                .iter()
                .zip(live)
                .any(|(b, &on)| !on && b.y == y);
        if !live[l.support] || broken_tier {
            continue;
        }
        let mut r = l.radii.as_vec3();
        let root = t.at(l.centre);
        let mut c = root;
        match kind {
            Kind::Birch => {
                r = (r * Vec3::new(1.27, 0.97, 1.32)).max(Vec3::new(1.65, 1.52, 1.65));
                c += 0.17 * root.with_y(0.);
            }
            Kind::Oak => {
                r = (r * Vec3::new(1.33, 1.23, 1.36)).max(Vec3::new(2., 1.62, 2.));
                c.y -= 0.32;
            }
            Kind::Spruce => {
                let radius = 1.04 + 0.88 * r.x;
                r = Vec3::new(radius, 0.84 + 0.064 * radius, radius);
                if l.leader {
                    r = Vec3::new(1.43, 2.04, 1.43);
                    c.y += 0.42;
                }
            }
        }
        let lobe = Lobe {
            kind,
            c,
            r,
            root,
            seed: l.seed,
            leader: l.leader,
        };
        m.supports.push(l.support);
        if kind == Kind::Spruce && root.y < 6. && method != Method::Fan {
            // Separate the two lowest skirts into short overlapping boughs.
            // Taper towards the cardinal log ends, exposing pockets of sky.
            let phase = (l.seed >> 40) as f32 * (TAU / 16777216.);
            for k in 0..5 {
                let a = std::f32::consts::FRAC_PI_2 * k as f32;
                let reach = 0.90 + 0.16 * (phase + 2.7 * k as f32).sin();
                let (offset, radii) = if k == 4 {
                    (Vec3::Y * 0.19, Vec3::new(1.58, 0.84, 1.58))
                } else {
                    let long = r.x * 0.53 * reach;
                    let short = r.x * 0.27;
                    let widths = if k % 2 == 0 {
                        Vec3::new(long, 0.81, short)
                    } else {
                        Vec3::new(short, 0.89, long)
                    };
                    (
                        radial(a) * long - Vec3::Y * (0.13 + 0.26 * (phase + a).cos()),
                        widths,
                    )
                };
                lobes.push(Lobe {
                    c: c + offset,
                    r: radii,
                    seed: l.seed.wrapping_add(k),
                    ..lobe
                });
                area += radii.x * (radii.y + radii.z);
            }
            continue;
        }
        area += r.x * (r.y + r.z);
        lobes.push(lobe);
    }
    if lobes.is_empty() {
        return m;
    }
    // Cover the outer elbows of the first fork, which can be a few metres
    // from a terminal shoot. Do not blanket the main trunk or the climbing gap.
    if kind != Kind::Spruce {
        let reach = kind.pick(1, 3, 0);
        for (i, &cell) in t.tree.blocks.iter().enumerate() {
            let p = cell - IVec3::Y * t.burial();
            let distance = p.x.abs() + p.z.abs();
            let low = kind == Kind::Oak && distance == 2 && (4..=6).contains(&p.y);
            let outer = kind == Kind::Oak && distance >= 4 && (6..=11).contains(&p.y);
            if !live[i] || !outer && (p.y < 4 || p.y > 7 || (distance != reach && !low)) {
                continue;
            }
            let root = t.root + t.pose.cell(cell).as_vec3() + 0.5 * Vec3::Y;
            let c = if outer {
                root
            } else {
                root + root.with_y(0.) * 0.23 + Vec3::Y * if low { -0.03 } else { 0.37 }
            };
            if lobes
                .iter()
                .any(|l| ((c - l.c) / l.r).length() < if low { 0.59 } else { 0.84 })
            {
                continue;
            }
            let r = if low || outer {
                Vec3::new(1.54, 1.17, 1.53)
            } else {
                kind.pick(
                    Vec3::new(1.47, 1.26, 1.38),
                    Vec3::new(2.14, 1.68, 2.1),
                    Vec3::ONE,
                )
            };
            lobes.push(Lobe {
                kind,
                c,
                r,
                root,
                seed: i as u64 + 41,
                leader: false,
            });
            m.supports.push(i);
            area += r.x * (r.y + r.z);
        }
    }
    if method == Method::Mass {
        // A shared painted volume replaces two strongly overlapping buds.
        // Regroup after a cut so an absent branch cannot inflate a survivor.
        let mut merged: Vec<Lobe> = Vec::new();
        for l in lobes {
            if let Some(other) = merged.iter_mut().find(|q| {
                !q.leader
                    && !l.leader
                    && (kind != Kind::Spruce || l.c.y > 6.)
                    && ((q.c - l.c) / (q.r + l.r)).length() < kind.pick(0.64, 0.78, 0.64)
            }) {
                let min = (l.c - l.r).min(other.c - other.r);
                let max = (l.c + l.r).max(other.c + other.r);
                other.c = (min + max) * 0.5;
                other.r = (max - min) * 0.5;
            } else {
                merged.push(l);
            }
        }
        lobes = merged;
    }
    let centre = lobes.iter().map(|l| l.c).sum::<Vec3>() / lobes.len() as f32;
    if method == Method::Surface {
        envelope(&mut m, &lobes, eye, centre, d);
        return m;
    }
    let budget = kind.pick(130., 192., 188.) * (1. - 0.5 * ramp(35., 80., d));
    let spare = (budget - lobes.len() as f32).max(0.);
    let mut partial = 0.;
    for l in lobes {
        partial += 1. + spare * l.r.x * (l.r.y + l.r.z) / area;
        let count = partial.floor() as usize;
        partial -= count as f32;
        match method {
            Method::Mass => l.core(&mut m, centre, d, false),
            Method::Cluster => {
                l.core(&mut m, centre, d, true);
                if d < 100. {
                    l.clusters(&mut m, centre, count)
                }
            }
            Method::Fan => {
                let density = 1. - 0.38 * ramp(36., 88., d) - 0.25 * ramp(88., 136., d);
                let n = kind.pick(22., 20., 17. + 1.9 * l.r.x) * density;
                l.fans(&mut m, centre, n.ceil() as usize, d);
            }
            Method::Surface => unreachable!(),
        }
    }
    // Opaque depth first, then the alpha-tested shells.
    m.faces[m.wood_end..].sort_by_key(|(_, p)| matches!(p, Paint::Cut(_)));
    m
}

// Reference workload for exactly these trees and cameras, before the
// global forest card cap. Use the existing live templates and shell code.
pub(super) fn reference(t: Tree<'_>, eye: Vec3) -> Model {
    let mut m = Model::default();
    let centre =
        t.tree.lumps.iter().map(|l| t.at(l.centre)).sum::<Vec3>() / t.tree.lumps.len() as f32;
    let spruce = matches!(t.species.leaf, super::grove::Leaf::Needle);
    let skin = canopy::Skin::new(spruce);
    let coarse = canopy::Skin::topology(if spruce { 2 } else { 3 }, spruce);
    for l in &t.tree.lumps {
        let mut core = canopy::Core::new(&t, l, centre, eye);
        let indices = if core.lod.volume >= 1. {
            &coarse
        } else {
            &skin.indices
        };
        m.cores += 1;
        for tri in indices.as_chunks::<3>().0 {
            m.faces.push((
                tri.map(|k| {
                    let v = skin.points[k as usize];
                    Vertex::new(core.position(v.p), canopy::spin(v.normal, core.yaw))
                }),
                Paint::Flat,
            ));
        }
        // The live path uses a half-metre prefix lookup and does the
        // final size curve at the real eye, after the worker's selection.
        let d = eye.distance(core.centre);
        let scale = 1. + 0.54 * ramp(4., 18., d) + 0.50 * ramp(24., 43., d);
        let mut rank = 0.;
        let mut last = 90.;
        core.lod.scale = None;
        core.shell(&t, l, &skin, |pt, turn, len, width| {
            while last > 0. && super::grove::Detail::at(last).fraction * l.leaves as f32 <= rank {
                last -= 0.5;
            }
            rank += 1.;
            let len = len * scale * ramp(2., 7., last - d);
            let f = (pt.p - eye).normalize();
            let x = f.cross(Vec3::Y).normalize_or_zero();
            let y = x.cross(f);
            let u = len * width * (x * turn.cos() + y * turn.sin());
            let v = len * (y * turn.cos() - x * turn.sin());
            m.card(0, pt.p - 0.5 * v, u, v, |_| pt.normal);
        });
    }
    m
}
