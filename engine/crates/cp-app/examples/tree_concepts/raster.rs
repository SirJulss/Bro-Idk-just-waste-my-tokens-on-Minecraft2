//! Perspective samples for colour, orthographic samples for shadows.
//! Work counts cover crown fragments before alpha and depth, including hidden cards.
use super::{
    Kind, Vec2, Vec3,
    clumps::Atlas,
    geometry::{Face, Model, Paint},
};
use std::f32::consts::FRAC_PI_2;

#[derive(Clone, Copy)]
pub(super) struct View {
    pub eye: Vec3,
    pub size: [usize; 2],
    front: Vec3,
    x: Vec3,
    y: Vec3,
    focal: f32,
    ortho: bool,
}

impl View {
    pub fn camera(kind: Kind, name: &str, side: bool, size: [usize; 2]) -> Self {
        let azimuth = kind.pick(0.61, 0.22, 0.42) + if side { FRAC_PI_2 } else { 0. };
        let axis = Vec3::new(azimuth.sin(), 0., azimuth.cos());
        let target = kind.pick(8.15, 8.35, 13.1);
        let (distance, height, aim, fov) = match name {
            "below" => (
                kind.pick(1.62, 2.48, 1.77),
                1.64,
                kind.pick(7.2, 6.8, 3.8),
                96.,
            ),
            "5" => (5., 1.64, kind.pick(7.5, 6.25, 4.2), 71.),
            _ => {
                let d = match name {
                    "150" => 150.,
                    "60" => 60.,
                    _ => 25.,
                };
                (d, 1.64, target, kind.pick(44., 50., 63.))
            }
        };
        let eye = axis * distance + Vec3::Y * height;
        let front = (Vec3::Y * aim - eye).normalize();
        let focal = 0.5 * size[1] as f32 / (0.5 * f32::to_radians(fov)).tan();
        Self::new(eye, front, size, focal, false)
    }

    fn new(eye: Vec3, front: Vec3, size: [usize; 2], focal: f32, ortho: bool) -> Self {
        let x = front.cross(Vec3::Y).normalize();
        Self {
            eye,
            size,
            front,
            x,
            y: front.cross(x),
            focal,
            ortho,
        }
    }

    pub fn ray(self, x: usize, y: usize) -> Vec3 {
        let dx = x as f32 + 0.5 - self.size[0] as f32 * 0.5;
        let dy = y as f32 + 0.5 - self.size[1] as f32 * 0.5;
        self.front + (dx * self.x + dy * self.y) / self.focal
    }

    fn project(self, p: Vec3) -> (Vec2, f32) {
        let delta = p - self.eye;
        let z = delta.dot(self.front);
        let f = if self.ortho {
            self.focal
        } else {
            self.focal / z
        };
        let centre = Vec2::from_array(self.size.map(|v| 0.5 * v as f32 - 0.5));
        (
            centre + f * Vec2::new(delta.dot(self.x), delta.dot(self.y)),
            z,
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub z: f32,
    pub normal: Vec3,
    pub paint: Paint,
    pub tone: f32,
}

pub(super) struct Buffer<'a> {
    pub view: View,
    pub data: Vec<Hit>,
    pub fragments: u64,
    atlas: &'a Atlas,
}

impl<'a> Buffer<'a> {
    pub fn draw(view: View, model: &Model, atlas: &'a Atlas) -> Self {
        let empty = Hit {
            z: f32::INFINITY,
            normal: Vec3::ZERO,
            paint: Paint::Flat,
            tone: 1.,
        };
        let mut b = Self {
            view,
            data: vec![empty; view.size[0] * view.size[1]],
            fragments: 0,
            atlas,
        };
        for &(f, paint) in &model.faces {
            let z = f.map(|v| (v.p - view.eye).dot(view.front) - 0.1);
            if z.iter().all(|&d| d >= 0.) {
                b.triangle(f, paint);
            } else if z.iter().any(|&d| d > 0.) {
                // Clip one plane before projecting near the trunk.
                let mut out = [f[0]; 4];
                let mut count = 0;
                for i in 0..3 {
                    let j = (i + 1) % 3;
                    if z[i] >= 0. {
                        out[count] = f[i];
                        count += 1;
                    }
                    if (z[i] >= 0.) != (z[j] >= 0.) {
                        out[count] = f[i].mix(f[j], z[i] / (z[i] - z[j]));
                        count += 1;
                    }
                }
                for k in 2..count {
                    b.triangle([out[0], out[k - 1], out[k]], paint);
                }
            }
        }
        b
    }

    fn triangle(&mut self, f: Face, paint: Paint) {
        let [(a, za), (b, zb), (c, zc)] = f.map(|v| self.view.project(v.p));
        let area = (b - a).perp_dot(c - a);
        if area.abs() < 0.00001 || (area > 0. && !matches!(paint, Paint::Cut(_))) {
            return;
        }
        let [w, h] = self.view.size;
        let lo = a.min(b).min(c).ceil().max(Vec2::ZERO).as_uvec2();
        let hi = (a.max(b).max(c) + Vec2::ONE)
            .min(Vec2::new(w as f32, h as f32))
            .as_uvec2();
        let ab = (b - a) / area;
        let ac = (c - a) / area;
        let inv = Vec3::new(za, zb, zc).recip();
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let q = Vec2::new(x as f32, y as f32) - a;
                let v = q.perp_dot(ac);
                let r = ab.perp_dot(q);
                if v < 0. || r < 0. || v + r > 1. {
                    continue;
                }
                self.fragments += u64::from(!matches!(
                    paint,
                    Paint::Bark | Paint::Grass | Paint::Bloom(_)
                ));
                let hit = &mut self.data[y as usize * w + x as usize];
                let mut weights = Vec3::new(1. - v - r, v, r);
                let z = if self.view.ortho {
                    weights.dot(Vec3::new(za, zb, zc))
                } else {
                    weights *= inv;
                    let z = weights.element_sum().recip();
                    weights *= z;
                    z
                };
                if z >= hit.z {
                    continue;
                }
                let [u, v, r] = weights.to_array();
                let tone = if let Paint::Cut(i) = paint {
                    let uv = u * f[0].uv + v * f[1].uv + r * f[2].uv;
                    let Some(tone) = self.atlas.sample(i, uv) else {
                        continue;
                    };
                    tone
                } else {
                    1.
                };
                let normal = (u * f[0].n + v * f[1].n + r * f[2].n).normalize_or_zero();
                *hit = Hit {
                    z,
                    normal,
                    paint,
                    tone,
                };
            }
        }
    }

    // The local grass is a scale cue only. Sample a world-locked grid so
    // all lighting and geometry comparisons see exactly the same patches.
    pub fn meadow(&mut self) {
        use super::geometry::Vertex;
        use cp_core::{
            hash::{Rng, hash_ivec3},
            math::IVec3,
        };
        let cam = self.view;
        if cam.front.y > 0.63 {
            return;
        }
        let origin = (cam.eye.with_y(0.) * 3.).floor().as_ivec3();
        let right = cam.x;
        for z in -96..=96 {
            for x in -96..=96 {
                let cell = origin + IVec3::new(x, 0, z);
                let p = cell.as_vec3() / 3.;
                let (screen, depth) = cam.project(p);
                let [w, h] = cam.size.map(|s| s as f32);
                if depth < 2. || screen.x < -100. || screen.x > w + 100. || screen.y > h + 160. {
                    continue;
                }
                let mut rng = Rng::new(hash_ivec3(66, cell), 9);
                let spread = super::paint::noise(Vec2::new(0.20 * p.x, 0.44 * p.z));
                let flower = spread > 0.72 && rng.f32() < 0.45;
                let size = 0.075 + 0.15 * spread + 0.08 * rng.f32();
                let base = p + Vec3::new(rng.f32(), 0., rng.f32()) / 3.;
                let v = |p: Vec3, g: f32| Vertex {
                    p,
                    n: Vec3::new(1., g, 0.),
                    uv: Vec2::ZERO,
                };
                for i in 0..5 {
                    let a = base + right * ((rng.f32() - 0.5) * 0.27);
                    let tip = a
                        + right * ((rng.f32() - 0.23) * 0.16)
                        + Vec3::Y * size * (0.62 + 0.55 * rng.f32());
                    let blade = right * (0.015 + 0.039 * rng.f32());
                    self.triangle(
                        [v(a - blade, 0.), v(a + blade, 0.), v(tip, 2.)],
                        Paint::Grass,
                    );
                    if flower && i == 0 {
                        let r = 0.042;
                        let c = tip + Vec3::Y * r * 0.52;
                        let petal = Paint::Bloom(spread > 0.80);
                        for k in 0..5 {
                            let angle = k as f32 * std::f32::consts::TAU / 5.;
                            let axis = right * angle.cos() + Vec3::Y * angle.sin() * 0.72;
                            let side = -right * angle.sin() + Vec3::Y * angle.cos() * 0.72;
                            let outer = c + r * axis;
                            self.triangle(
                                [
                                    v(c, 0.),
                                    v(outer - r * 0.5 * side, 0.),
                                    v(outer + r * 0.5 * side, 0.),
                                ],
                                petal,
                            );
                        }
                    }
                }
            }
        }
    }

    pub fn coverage(&self) -> usize {
        self.data
            .iter()
            .filter(|h| h.z.is_finite() && h.paint != Paint::Bark)
            .count()
    }
}

pub(super) struct Shade<'a>(Buffer<'a>);

impl<'a> Shade<'a> {
    pub fn new(sun: Vec3, model: &Model, atlas: &'a Atlas) -> Self {
        let view = View::new(Vec3::Y * 12. + sun * 42., -sun, [896; 2], 896. / 34., true);
        Self(Buffer::draw(view, model, atlas))
    }

    // Optical depth proxy. Round off hard occlusion over about one twig width.
    pub fn light(&self, p: Vec3) -> f32 {
        let (uv, z) = self.0.view.project(p);
        let size = self.0.view.size[0];
        let [x, y] = uv.as_uvec2().to_array().map(|n| n as usize);
        if x < 2 || y < 2 || x + 3 >= size || y + 3 >= size {
            return 1.;
        }
        let mut s = 0.;
        for dy in [y - 2, y, y + 2] {
            for dx in [x - 2, x, x + 2] {
                let delta = z - self.0.data[dy * size + dx].z;
                s += 1. - super::ramp(0.09, 1.26, delta);
            }
        }
        s / 9.
    }
}
