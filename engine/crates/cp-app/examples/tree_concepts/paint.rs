//! Approximate the study's wrapped diffuse, cool ambient, warm transmission
//! and air perspective in display space. No exposure changes between crowns.
use super::{
    Kind, Vec2, Vec3,
    clumps::Atlas,
    geometry::Paint,
    ramp,
    raster::{Buffer, Hit, Shade},
};
use cp_core::{hash::hash_ivec3, math::IVec3};

fn rgb(r: f32, g: f32, b: f32) -> Vec3 {
    Vec3::new(r, g, b)
}

pub(super) fn noise(q: Vec2) -> f32 {
    let k = q.floor().as_ivec2().extend(0);
    let sample = |x, y| (hash_ivec3(131, k + IVec3::new(x, y, 0)) >> 40) as f32 / 16777216.;
    let t = q - q.floor();
    let row = |y| sample(0, y) * (1. - t.x) + sample(1, y) * t.x;
    row(0) * (1. - t.y) + row(1) * t.y
}

pub(super) struct Light {
    pub sun: Vec3,
    ambient: Vec3,
    direct: Vec3,
    horizon: Vec3,
    zenith: Vec3,
    evening: bool,
}

impl Light {
    pub fn new(evening: bool) -> Self {
        if evening {
            Self {
                sun: rgb(-0.88, 0.34, 0.39).normalize(),
                ambient: rgb(0.53, 0.49, 0.67),
                direct: rgb(1.32, 0.84, 0.48),
                horizon: rgb(255., 176., 121.),
                zenith: rgb(77., 87., 157.),
                evening,
            }
        } else {
            Self {
                sun: rgb(-0.45, 0.79, 0.41).normalize(),
                ambient: rgb(0.52, 0.63, 0.76),
                direct: rgb(1.02, 0.88, 0.63),
                horizon: rgb(217., 236., 228.),
                zenith: rgb(49., 125., 193.),
                evening,
            }
        }
    }

    fn air(&self, c: Vec3, z: f32) -> Vec3 {
        let mist = self.horizon.lerp(self.zenith, 0.29);
        c.lerp(mist, 1. - (-0.0039 * (z - 8.).max(0.)).exp())
    }

    fn sky(&self, dir: Vec3) -> Vec3 {
        let h = dir.y.max(0.);
        let glow = (1. - dir.dot(self.sun)).max(0.);
        let mut c = self
            .horizon
            .lerp(self.zenith, (1. - (-3.24 * h).exp()).sqrt());
        if h > 0.02 {
            let q = Vec2::new(dir.x, dir.z) / (h + 0.12);
            let p = q * Vec2::new(1.6, 2.4) + Vec2::new(13.2, 45.1);
            let cloud = 0.61 * noise(p)
                + 0.23 * noise(p * 2.7)
                + 0.11 * noise(p * 6.6)
                + 0.05 * noise(p * 19.);
            let tone = if self.evening {
                rgb(255., 195., 150.)
            } else {
                rgb(255., 252., 243.)
            };
            let fade = ramp(0.04, 0.27, h) * (1. - ramp(0.42, 0.86, h));
            c = c.lerp(tone, ramp(0.54, 0.73, cloud) * 0.84 * fade);
        }
        let bearing = dir.x + 0.18 * dir.z;
        let ridge = |s: f32| {
            0.044 * noise(Vec2::new(bearing * s, 11.))
                + 0.006 * noise(Vec2::new(bearing * s * 8., 6.))
        };
        let hill = if self.evening {
            rgb(140., 117., 129.)
        } else {
            rgb(110., 162., 145.)
        };
        c = c.lerp(
            hill.lerp(self.horizon, 0.53),
            1. - ramp(0., 0.006, h - 0.032 - ridge(6.)),
        );
        c = c.lerp(hill, 1. - ramp(0., 0.004, h - ridge(9.)));
        c + rgb(254., 185., 97.) * (0.66 * (-glow * 9.).exp() + 1.3 * (-glow * 920.).exp())
    }

    fn meadow(&self, p: Vec3, z: f32, shadow: &Shade<'_>) -> Vec3 {
        if z > 450. {
            return self.horizon.lerp(self.zenith, 0.29);
        }
        let q = Vec2::new(p.x, p.z);
        let patch = noise(q * 0.19);
        let mottled = noise(q * Vec2::new(0.47, 1.52));
        let grain = noise(q * Vec2::new(9., 6.));
        let t = 0.58 * patch + 0.27 * mottled + 0.15 * grain;
        let grass = rgb(58., 105., 56.).lerp(rgb(170., 182., 85.), t);
        let ao = ramp(0., 2.8, q.length());
        let light =
            self.ambient * (0.64 + 0.28 * ao) + self.direct * shadow.light(p) * (0.65 + 0.12 * ao);
        self.air(grass * light, z)
    }

    fn bark(&self, kind: Kind, p: Vec3, n: Vec3, s: f32) -> Vec3 {
        let q = Vec2::new(p.x + 0.78 * p.z, p.y + n.y * p.z);
        let cut = (q * 16.).floor() / 16.;
        let fleck = noise(cut * Vec2::new(7.5, 4.));
        let grain = noise(cut * Vec2::new(4.2, 0.66));
        let base = if kind == Kind::Birch {
            let mark = noise(cut * Vec2::new(2.4, 11.));
            rgb(239., 227., 193.).lerp(
                rgb(67., 53., 54.),
                ramp(0.71, 0.84, mark + 0.11 * fleck - 0.045),
            )
        } else {
            kind.pick(Vec3::ZERO, rgb(126., 70., 45.), rgb(97., 62., 47.))
        };
        let light = self.ambient * (0.67 + 0.14 * n.y)
            + self.direct * n.dot(self.sun).max(0.) * (0.14 + 0.86 * s);
        let occlusion = 1. - 0.49 * ramp(2.4, 6., p.y) * (1. - s);
        base * light
            * (0.61 + 0.54 * grain + 0.32 * fleck)
            * (0.66 + 0.34 * ramp(0., 2., p.y))
            * occlusion
    }

    fn foliage(&self, kind: Kind, p: Vec3, view: Vec3, hit: Hit, s: f32, atlas: &Atlas) -> Vec3 {
        let n = hit.normal;
        let top = ramp(-0.95, 0.94, n.y);
        let height = ramp(3., kind.pick(16., 16., 26.), p.y);
        let lambert = n.dot(self.sun);
        let warm = ramp(-0.65, 0.8, lambert);
        let tint = rgb(0.76, 0.87, 1.08).lerp(rgb(1.15, 1.05, 0.85), warm);
        let diff = ramp(-0.72, 1., lambert);
        let fill = self.ambient * (0.55 + 0.44 * top) * (0.84 + 0.16 * height);
        let through = ramp(0.46, 0.99, self.sun.dot(view));
        let light = self.direct * ((0.32 + 0.68 * s) * diff + 0.62 * through * (0.23 + 0.77 * s));
        let base = kind.pick(
            rgb(220., 128., 28.),
            rgb(108., 149., 54.),
            rgb(54., 116., 86.),
        );
        let local = Vec2::new(p.x + 0.61 * p.z, p.y - 0.54 * p.z);
        let broad = noise(local * 0.91);
        let pigment = match hit.paint {
            Paint::Inner => 0.69 + 0.16 * broad,
            Paint::Flat => 0.92 + 0.12 * broad,
            Paint::Soft => {
                let uv = if n.y.abs() > 0.68 {
                    Vec2::new(p.x, p.z)
                } else if n.x.abs() > 0.68 {
                    Vec2::new(p.z, p.y)
                } else {
                    Vec2::new(p.x, p.y)
                };
                let q = uv * 0.76 + 0.14 * Vec2::new(noise(local), noise(local + 9.));
                let stroke = |q: Vec2| {
                    let tile = (q.floor().as_ivec2().element_sum() & 3) as usize;
                    atlas.sample(tile, q - q.floor())
                };
                let ink = stroke(q).or_else(|| stroke(q + 0.5)).unwrap_or(0.86);
                0.82 + 0.32 * broad + (ink - 0.94) * 0.89 * (1. - ramp(15., 70., hit.z))
            }
            Paint::Cut(_) => hit.tone * (0.92 + 0.14 * broad),
            _ => unreachable!(),
        };
        // A little ground bounce helps the eye separate overlapping boughs
        // against a dark underside. Keep the centre nearest the wood cool.
        let outward = ramp(0.35, kind.pick(3.5, 6.8, 4.4), p.with_y(0.).length());
        let bounce = kind.pick(rgb(42., 22., 4.), rgb(22., 28., 7.), rgb(27., 46., 26.));
        let dark = (rgb(7., 11., 25.) + bounce * outward * (0.39 + 0.61 * broad))
            * (1. - top)
            * (1. - 0.65 * s);
        let lit = base * tint * (fill + light) * (0.89 + 0.16 * height)
            + rgb(27., 21., 4.) * warm * top * s;
        dark + lit * pigment
    }
}

pub(super) fn resolve(
    kind: Kind,
    b: &Buffer<'_>,
    atlas: &Atlas,
    lighting: Option<(&Light, &Shade<'_>)>,
    aa: usize,
) -> Vec<u8> {
    let cam = b.view;
    let [w, h] = cam.size.map(|n| n / aa);
    let mut pixels = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let mut sum = Vec3::ZERO;
            let mut covered = 0;
            for dy in 0..aa {
                for dx in 0..aa {
                    let (i, j) = (aa * x + dx, aa * y + dy);
                    let hit = b.data[j * cam.size[0] + i];
                    let Some((sky, shadow)) = lighting else {
                        covered += usize::from(hit.z.is_finite());
                        continue;
                    };
                    let ray = cam.ray(i, j);
                    let c = if hit.z.is_finite() {
                        let p = cam.eye + ray * hit.z;
                        let s = shadow.light(p);
                        match hit.paint {
                            Paint::Grass => {
                                sky.meadow(p, hit.z, shadow) * (0.81 + 0.41 * hit.normal.y)
                            }
                            Paint::Bloom(orange) => {
                                let colour = if orange {
                                    rgb(255., 138., 69.)
                                } else {
                                    rgb(255., 240., 203.)
                                };
                                sky.air(colour * (sky.ambient + sky.direct * s * 0.66), hit.z)
                            }
                            Paint::Bark => sky.air(sky.bark(kind, p, hit.normal, s), hit.z),
                            _ => {
                                sky.air(sky.foliage(kind, p, ray.normalize(), hit, s, atlas), hit.z)
                            }
                        }
                    } else if ray.y >= 0. {
                        sky.sky(ray.normalize())
                    } else {
                        let z = -cam.eye.y / ray.y;
                        sky.meadow(cam.eye + z * ray, z, shadow)
                    };
                    sum += c;
                }
            }
            if lighting.is_none() {
                pixels.extend([if 2 * covered >= aa * aa { 0 } else { 255 }; 3]);
            } else {
                pixels.extend((sum / (aa * aa) as f32).to_array().map(|c| (c + 0.5) as u8));
            }
        }
    }
    pixels
}
