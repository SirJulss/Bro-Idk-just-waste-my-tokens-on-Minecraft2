//! Small software rasteriser for the study. Opaque samples, camera-facing
//! leaf cutouts, ray intersections for log cells and indexed crown meshes.
use super::{
    Drift, Leaf, Result, Rgb, Tree,
    canopy::{Core, Skin, spin},
    ramp,
};
use cp_core::{
    hash::{Rng, hash_ivec3, hash_str},
    math::{Vec2, Vec3},
};
use std::{f32::consts::TAU, fs::File, io::BufWriter, path::PathBuf};

fn rgb(c: Rgb) -> Vec3 {
    Vec3::from_array(c.map(f32::from))
}

// Broad broken strokes in local space. The same coordinates on a core and
// on its shell give the same paint, irrespective of individual card turns.
fn paint(p: Vec3) -> f32 {
    let q = Vec2::new(p.x + 0.61 * p.z, p.y - 0.54 * p.z);
    let cell = q.floor().as_ivec2().extend(0);
    let f = q - q.floor();
    let sample = |x, y| {
        let key = cell + cp_core::math::IVec3::new(x, y, 0);
        (hash_ivec3(14159, key) >> 40) as f32 * (1. / 16777216.)
    };
    let row = |y| sample(0, y) * (1. - f.x) + sample(1, y) * f.x;
    row(0) * (1. - f.y) + row(1) * f.y
}

#[derive(Clone, Copy)]
pub(super) struct Camera {
    eye: Vec3,
    front: Vec3,
    right: Vec3,
    up: Vec3,
    focal: f32,
}

impl Camera {
    pub(super) fn new(eye: Vec3, aim: Vec3, fov: f32) -> Self {
        let front = (aim - eye).normalize();
        let right = front.cross(Vec3::Y).normalize();
        Self {
            eye,
            front,
            right,
            up: right.cross(front),
            focal: 0.5 / (0.5 * fov.to_radians()).tan(),
        }
    }

    fn project(self, p: Vec3) -> (Vec2, f32) {
        let r = p - self.eye;
        let z = r.dot(self.front);
        (
            Vec2::new(r.dot(self.right), -r.dot(self.up)) * (self.focal / z),
            z,
        )
    }

    fn ray(self, uv: Vec2) -> Vec3 {
        self.front + (self.right * uv.x - self.up * uv.y) / self.focal
    }
}

#[derive(Clone, Copy)]
struct Sky {
    sun: Vec3,
    light: Vec3,
    fill: Vec3,
    horizon: Vec3,
    zenith: Vec3,
}

impl Sky {
    fn new(evening: bool) -> Self {
        if evening {
            Self {
                sun: Vec3::new(-0.31, 0.20, -0.93).normalize(),
                light: Vec3::new(1.38, 0.80, 0.43),
                fill: Vec3::new(0.39, 0.38, 0.55),
                horizon: rgb([255, 171, 120]),
                zenith: rgb([78, 91, 150]),
            }
        } else {
            Self {
                sun: Vec3::new(-0.57, 0.81, 0.26).normalize(),
                light: Vec3::new(0.96, 0.84, 0.62),
                fill: Vec3::new(0.45, 0.55, 0.70),
                horizon: rgb([204, 226, 225]),
                zenith: rgb([46, 123, 177]),
            }
        }
    }

    fn air(self, colour: Vec3, z: f32) -> Vec3 {
        colour.lerp(self.horizon, 1. - (-0.005 * (z - 10.).max(0.)).exp())
    }

    fn background(self, ray: Vec3) -> Vec3 {
        let d = ray.normalize();
        let base = self
            .horizon
            .lerp(self.zenith, (1. - (-2.85 * d.y.max(0.)).exp()).sqrt());
        let r = (self.sun - d).length_squared();
        base + rgb([255, 199, 110]) * (0.56 * (-r * 13.).exp() + 1.5 * (-r * 1300.).exp())
    }

    // One continuous normal field per lump. The view lobe follows the light,
    // never the random orientation of an individual leaf.
    fn foliage(self, base: Vec3, radial: Vec3, crown: Vec3, through: f32, spruce: bool) -> Vec3 {
        let n = (radial + crown * if spruce { 0.25 } else { 1.28 }).normalize_or_zero();
        let top = ramp(-0.85, 0.96, n.y);
        let diffuse = ramp(-0.52, 1., n.dot(self.sun));
        let fill = base * self.fill * (0.55 + 0.57 * top) + rgb([3, 13, 27]) * (1. - top);
        let tint = base * (0.63 + 0.47 * top) + rgb([21, 13, 2]) * top;
        fill + tint * self.light * (diffuse + through * (0.55 + 0.45 * top))
    }
}

struct Panel {
    pixels: Vec<u8>,
    ink: Vec<u8>,
    cost: [usize; 2],
}

const AA: usize = 2;

pub(super) struct Picture {
    camera: Camera,
    half: Vec2,
    pitch: usize,
    depth: Vec<f32>,
    colour: Vec<Vec3>,
    writes: usize,
    sky: Sky,
}

impl Picture {
    fn landscape(&mut self, trees: &[Tree<'_>]) {
        // Project each closed core and log onto the floor along the light.
        // One small cache in local metres for the whole field of view.
        const SIZE: usize = 1024;
        const STEP: f32 = 0.125;
        let sky = self.sky;
        let mut shade = vec![0.0f32; SIZE * SIZE];
        let origin = Vec2::new(-64., -80.);
        let sun = sky.sun;
        let xz = |p: Vec3| Vec2::new(p.x, p.z);
        let axis = xz(sun).normalize();
        let mut cast = |c: Vec3, radii: Vec3| {
            let p = (xz(c - sun * (c.y / sun.y)) - origin) / STEP;
            let across = 0.5 * (radii.x + radii.z) / STEP;
            let along = across.hypot(radii.y * xz(sun).length() / (STEP * sun.y));
            let lo = (p - Vec2::splat(along)).max(Vec2::ZERO).as_uvec2();
            let hi = (p + Vec2::splat(along + 1.))
                .min(Vec2::splat(SIZE as f32))
                .as_uvec2();
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    let q = Vec2::new(x as f32, y as f32) - p;
                    let r2 =
                        Vec2::new(q.dot(axis) / along, q.perp_dot(axis) / across).length_squared();
                    let slot = &mut shade[y as usize * SIZE + x as usize];
                    *slot = slot.max(1. - ramp(0.65, 1., r2));
                }
            }
        };
        for t in trees {
            for l in &t.tree.lumps {
                cast(t.at(l.centre), l.radii.as_vec3());
            }
            for &b in &t.tree.blocks {
                if b.y < t.burial() {
                    continue;
                }
                let foot = t.root + t.pose.cell(b).as_vec3();
                cast(foot + Vec3::Y * 0.5, Vec3::splat(0.63));
                if b.y == t.burial() {
                    cast(foot, Vec3::new(0.86, 0.02, 0.86));
                }
            }
        }
        for (i, pixel) in self.colour.iter_mut().enumerate() {
            let xy = Vec2::new((i % self.pitch) as f32 + 0.5, (i / self.pitch) as f32 + 0.5);
            let ray = self.camera.ray(xy - self.half);
            if ray.y >= 0. {
                *pixel = sky.background(ray);
                continue;
            }
            let z = -self.camera.eye.y / ray.y;
            self.depth[i] = z;
            let p = self.camera.eye + z * ray;
            let uv = (xz(p) - origin) / STEP;
            let mut s = 0.;
            if uv.min_element() >= 0. && uv.max_element() < (SIZE - 1) as f32 {
                let j = uv.y as usize * SIZE + uv.x as usize;
                let f = uv.fract();
                let row = |k: usize| shade[k] + f.x * (shade[k + 1] - shade[k]);
                s = row(j) * (1. - f.y) + row(j + SIZE) * f.y;
            }
            let t = 0.64 * paint(p * 0.17) + 0.26 * paint(p * 0.86) + 0.10 * paint(p * 7.7);
            let field = rgb([96, 129, 53]).lerp(rgb([190, 186, 91]), t);
            let light = sky.fill * 0.82 + sky.light * (0.77 * (1. - s));
            *pixel = sky.air(field * light, z);
        }
    }

    fn meadow(&mut self, drifts: &[Drift]) {
        if drifts.is_empty() {
            return;
        }
        // Disjoint bands with one colour per patch. They serve only as scale
        // references for the forest edge, independent of the live meadow.
        let mut rng = Rng::new(14159, hash_str("tree.meadow"));
        for band in 0..7 {
            for column in -3..=3 {
                let d = &drifts[rng.range_u32(0, drifts.len() as u32) as usize];
                let mut patch = rng.fork(hash_str(&d.kind) ^ (band * 7 + column + 3) as u64);
                let depth = 4.3 + band as f32 * 4. + rng.f32();
                let centre = column as f32 * 12. + rng.f32() * 7. - 3.5;
                if centre.abs() > depth * 1.2 + 6. {
                    continue;
                }
                let [min, max] = d.length_m;
                let span = patch.range_u32(min, max + 1) as f32;
                let count = (span * span * d.aspect * 10.) as usize;
                let c = rgb(d.rgb) * (self.sky.fill * 0.84 + self.sky.light * 0.56);
                for _ in 0..count {
                    let a = patch.f32() * TAU;
                    let r = patch.f32().sqrt() * span * 0.5;
                    let p = Vec3::new(centre + a.cos() * r, 0., -depth + d.aspect * r * a.sin());
                    let h = d.height_m * (0.66 + patch.f32() * 0.49);
                    let top = p + Vec3::new(0.04, h, 0.);
                    self.flower_stem(p, top, 0.011, rgb([86, 104, 39]));
                    let angle = patch.f32() * TAU;
                    for i in 0..6 {
                        let t = angle + i as f32 * TAU / 6.;
                        let petal = Vec3::new(t.cos(), 0.55 * t.sin(), 0.);
                        self.card(top + 0.042 * petal, Leaf::Oval, t + 1.57, 0.087, 0.45, c);
                    }
                    self.card(top + 0.015 * Vec3::Z, Leaf::Oval, 0., 0.042, 1., c * 0.47);
                }
            }
        }
    }

    pub(super) fn render(
        camera: Camera,
        [w, h]: [usize; 2],
        evening: bool,
        trees: &[Tree<'_>],
        drifts: &[Drift],
        file: PathBuf,
    ) -> Result<[usize; 2]> {
        let pic = Self::draw(camera, [w, h], evening, trees, drifts, true);
        Self::save(file, [w, h], &pic.pixels)?;
        Ok(pic.cost)
    }

    fn draw(
        mut camera: Camera,
        [w, h]: [usize; 2],
        evening: bool,
        trees: &[Tree<'_>],
        drifts: &[Drift],
        ground: bool,
    ) -> Panel {
        let pitch = w * AA;
        camera.focal *= (h * AA) as f32;
        let mut pic = Self {
            camera,
            half: Vec2::new(pitch as f32, (h * AA) as f32) * 0.5,
            pitch,
            depth: vec![f32::INFINITY; pitch * h * AA],
            colour: vec![Vec3::ZERO; pitch * h * AA],
            writes: 0,
            sky: Sky::new(evening),
        };
        if ground {
            pic.landscape(trees);
        } else {
            for (i, pixel) in pic.colour.iter_mut().enumerate() {
                *pixel = pic.sky.background(
                    camera.ray(Vec2::new((i % pitch) as f32, (i / pitch) as f32) - pic.half),
                );
            }
        }
        let skins = [Skin::new(false), Skin::new(true)];
        // Keep the cores in front of the leaf pass in submission order, too.
        for tree in trees {
            pic.wood(tree);
        }
        pic.writes = 0;
        for tree in trees {
            pic.crown(tree, false, &skins);
        }
        let cores = pic.writes;
        pic.writes = 0;
        for tree in trees {
            pic.crown(tree, true, &skins);
        }
        let cards = pic.writes;
        for tree in trees {
            if tree.autumn.is_some() {
                pic.litter(tree);
            }
        }
        pic.meadow(drifts);
        let mut ink = Vec::with_capacity(w * h * 3);
        let mut pixels = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let mut covered = 0;
                let mut sum = Vec3::ZERO;
                for j in 0..AA {
                    let i = (AA * y + j) * pitch + AA * x;
                    for k in 0..AA {
                        sum += pic.colour[i + k];
                        covered += usize::from(pic.depth[i + k].is_finite());
                    }
                }
                ink.extend([if covered >= AA { 0 } else { 255 }; 3]);
                let c = sum / (AA * AA) as f32;
                pixels.extend(c.to_array().map(|x| (x + 0.5) as u8));
            }
        }
        Panel {
            pixels,
            ink,
            cost: [cores, cards].map(|n| n / (AA * AA)),
        }
    }

    pub(super) fn comparison(
        file: PathBuf,
        [w, h]: [usize; 2],
        panels: &[(Camera, Tree<'_>)],
        silhouette: bool,
    ) -> Result<()> {
        let mut pixels = Vec::new();
        let (cols, rows) = if silhouette {
            (2, panels.len())
        } else {
            (panels.len(), 1)
        };
        for (i, (cam, tree)) in panels.iter().enumerate() {
            let pic = Self::draw(*cam, [w, h], false, std::slice::from_ref(tree), &[], false);
            if silhouette {
                for (colour, ink) in pic
                    .pixels
                    .chunks_exact(3 * w)
                    .zip(pic.ink.chunks_exact(3 * w))
                {
                    pixels.extend_from_slice(colour);
                    pixels.extend_from_slice(ink);
                }
            } else {
                pixels.resize(w * h * cols * 3, 0);
                for (y, line) in pic.pixels.chunks_exact(3 * w).enumerate() {
                    let first = (y * cols + i) * 3 * w;
                    pixels[first..first + 3 * w].copy_from_slice(line);
                }
            }
        }
        Self::save(file, [w * cols, h * rows], &pixels)
    }

    fn save(file: PathBuf, [w, h]: [usize; 2], pixels: &[u8]) -> Result<()> {
        let mut encoder =
            png::Encoder::new(BufWriter::new(File::create(file)?), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(pixels)?;
        writer.finish()?;
        Ok(())
    }

    // Centres in image space relative to the principal point, z in metres.
    fn samples(
        &mut self,
        pos: Vec2,
        extent: Vec2,
        near: f32,
        mut sample: impl FnMut(Vec2) -> Option<(f32, Vec3)>,
    ) {
        let p = self.half + pos - Vec2::splat(0.5);
        let lo = (p - extent).ceil().max(Vec2::ZERO).as_uvec2();
        let hi = (p + extent + Vec2::ONE).min(2. * self.half).as_uvec2();
        for y in lo.y..hi.y {
            let row = y as usize * self.pitch;
            for x in lo.x..hi.x {
                let i = row + x as usize;
                if self.depth[i] <= near {
                    continue;
                }
                let offset = Vec2::new(x as f32, y as f32) - p;
                if let Some((z, c)) = sample(offset)
                    && z > 0.05
                    && z < self.depth[i]
                {
                    self.depth[i] = z;
                    self.colour[i] = c;
                    self.writes += 1;
                }
            }
        }
    }

    // Conservative perspective bounds. Close-up views can intersect a bound.
    fn solid(&mut self, centre: Vec3, r: f32, mut hit: impl FnMut(Vec3) -> Option<(f32, Vec3)>) {
        let cam = self.camera;
        let (p, z) = cam.project(centre);
        if z + r <= 0.05 {
            return;
        }
        let (p, extent) = if z <= r {
            (Vec2::ZERO, self.half)
        } else {
            (p, (p.abs() + Vec2::splat(cam.focal)) * (r / (z - r)))
        };
        self.samples(p, extent, z - r, |delta| hit(cam.ray(p + delta)));
    }

    fn flower_stem(&mut self, from: Vec3, to: Vec3, width: f32, base: Vec3) {
        let (a, za) = self.camera.project(from);
        let (b, zb) = self.camera.project(to);
        if za.min(zb) < 0.1 {
            return;
        }
        let v = b - a;
        let r = 0.5 * width * self.camera.focal / za.min(zb);
        let extent = 0.5 * v.abs() + Vec2::splat(r);
        self.samples((a + b) * 0.5, extent, za.min(zb), |d| {
            let t = (d.dot(v) / v.length_squared().max(0.01) + 0.5).clamp(0., 1.);
            let q = d - v * (t - 0.5);
            (q.length_squared() < r * r * (1. - 0.42 * t)).then_some((za + (zb - za) * t, base))
        });
    }

    fn litter(&mut self, tree: &Tree<'_>) {
        let colour = rgb(tree.autumn.unwrap_or(tree.colour)) * 0.78;
        for l in &tree.tree.lumps {
            let mut rng = Rng::new(l.seed, hash_str("tree.litter"));
            let centre = tree.at(l.centre);
            let radius = l.radii.x as f32 * 1.45;
            for _ in 0..l.leaves / 15 {
                let a = rng.f32() * TAU;
                let p = centre + Vec3::new(a.sin(), 0., a.cos()) * radius * rng.f32().sqrt();
                let at = Vec3::new(p.x, 0.023, p.z);
                self.card(
                    at,
                    tree.species.leaf,
                    1.4 + 0.36 * rng.f32(),
                    0.12 + 0.14 * rng.f32(),
                    0.27,
                    colour,
                );
            }
        }
    }

    fn wood(&mut self, tree: &Tree<'_>) {
        let cam = self.camera;
        let sky = self.sky;
        let base = rgb(tree.species.bark);
        for &cell in &tree.tree.blocks {
            if cell.y < tree.burial() {
                continue;
            }
            let centre = tree.root + tree.pose.cell(cell).as_vec3() + 0.5 * Vec3::Y;
            let rel = centre - cam.eye;
            self.solid(centre, 0.867, |ray| {
                let inv = ray.recip();
                let a = (rel - Vec3::splat(0.5)) * inv;
                let b = (rel + Vec3::splat(0.5)) * inv;
                let enter = a.min(b);
                let z = enter.max_element();
                if z > a.max(b).min_element() || z < 0.05 {
                    return None;
                }
                let n = if z == enter.y {
                    Vec3::Y
                } else if z == enter.x {
                    Vec3::X
                } else {
                    Vec3::Z
                };
                let n = -n * ray.signum();
                let p = cam.eye + z * ray;
                let grain = paint(p * Vec3::new(4.5, 1.1, 5.2)) + 0.5 * paint(p * 12.);
                let shade = 0.51 + 0.49 * ramp(0., 4., p.y);
                let bark = if matches!(tree.species.leaf, Leaf::Diamond) {
                    let mark = paint(p * Vec3::new(1.7, 13., 1.8));
                    base * (1. - 0.65 * ramp(0.75, 0.93, mark))
                } else {
                    base
                };
                let c = bark
                    * (0.84 + 0.18 * grain)
                    * (sky.fill + sky.light * n.dot(sky.sun).max(0.) * shade);
                Some((z, sky.air(c, z)))
            });
        }
    }

    fn crown(&mut self, tree: &Tree<'_>, cards: bool, skins: &[Skin; 2]) {
        let cam = self.camera;
        let sky = self.sky;
        let lumps = &tree.tree.lumps;
        let centre = lumps.iter().map(|l| tree.at(l.centre)).sum::<Vec3>() / lumps.len() as f32;
        for l in lumps {
            let core = Core::new(tree, l, centre, cam.eye);
            let skin = &skins[usize::from(core.spruce)];
            let delta = core.centre - cam.eye;
            let d = delta.length();
            let base = tree.tint(core.lod) * (0.93 + 0.16 * core.crown.y);
            let through = 0.97 * ramp(0.67, 1., sky.sun.dot(delta / d));
            let light = |n, t| sky.foliage(base, n, core.crown, t, core.spruce);
            if cards {
                core.shell(tree, l, skin, |pt, angle, len, width| {
                    let col =
                        light(pt.normal, through) * (0.87 + 0.095 * paint(pt.p * 3.)) * pt.tone;
                    self.card(pt.p, tree.species.leaf, angle, len, width, sky.air(col, d));
                });
                continue;
            }
            let projected: Vec<_> = skin
                .points
                .iter()
                .map(|v| {
                    let p = core.position(v.p);
                    let (xy, z) = cam.project(p);
                    (
                        xy,
                        z,
                        p,
                        light(spin(v.normal, core.yaw), through * 0.74) * v.tone,
                    )
                })
                .collect();
            for tri in skin.indices.as_chunks::<3>().0 {
                let [(a, z0, p0, c0), (b, z1, p1, c1), (c, z2, p2, c2)] =
                    [0, 1, 2].map(|i| projected[tri[i] as usize]);
                let zmin = z0.min(z1).min(z2);
                if zmin < 0.05 {
                    continue;
                }
                let (ab, ac) = (b - a, c - a);
                let area = ab.perp_dot(ac);
                if area.abs() < 0.001 {
                    continue;
                }
                let (lo, hi) = (a.min(b).min(c), a.max(b).max(c));
                let mid = 0.5 * (lo + hi);
                self.samples(mid, (hi - lo) * 0.5, zmin, |q| {
                    let ap = q + mid - a;
                    let v = ap.perp_dot(ac) / area;
                    let w = ab.perp_dot(ap) / area;
                    let u = 1. - v - w;
                    if u.min(v).min(w) < 0. {
                        return None;
                    }
                    let z = 1. / (u / z0 + v / z1 + w / z2);
                    let (u, v, w) = (u * z / z0, v * z / z1, w * z / z2);
                    let p = u * p0 + v * p1 + w * p2;
                    let brush = paint(p * 10.4);
                    let shade =
                        0.62 + 0.21 * paint(p * 2.6) + 0.19 * brush + 0.08 * core.lod.volume;
                    Some((z, sky.air((u * c0 + v * c1 + w * c2) * shade, z)))
                });
            }
        }
    }

    fn card(&mut self, at: Vec3, shape: Leaf, angle: f32, length: f32, width: f32, colour: Vec3) {
        let (p, z) = self.camera.project(at);
        let r = 0.5 * length * self.camera.focal / z;
        if z < 0.1 || r < 0.3 {
            return;
        }
        let (s, c) = angle.sin_cos();
        self.samples(p, Vec2::splat(1.1 * r), z, |q| {
            let x = (q.x * c - q.y * s).abs() / (r * width);
            let y = (q.x * s + q.y * c) / r;
            let t = 1. - y * y;
            if t <= 0. {
                return None;
            }
            let inside = match shape {
                Leaf::Lobed => x * x < t * (0.72 + 0.24 * (y * 12.).cos()) * (1. - 0.45 * y),
                Leaf::Needle => x < 0.62 * t,
                Leaf::Diamond => x < (1. - y.abs()) * (1. + 0.46 * y),
                Leaf::Petal => x * x < t * (0.82 + 0.49 * y) && y < 0.85 + x * 0.6,
                Leaf::Oval => x * x < t * 0.8,
            };
            inside.then_some((z, colour * (1. + 0.045 * y)))
        });
    }
}
