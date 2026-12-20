//! One weather per body (LICHT §6.7): the field of `atmosphere/clouds.wgsl` for the CPU. The
//! clouds over the ground and the cover seen from space read the same field on the GPU. The app
//! asks this one for the threshold that gives a layer its mean cover, and for the cover over a
//! place. Both versions hash integers alone, so they agree up to rounding.

use cp_core::{
    det,
    math::{Vec2, Vec3},
};

/// Coverage from which a layer is a closed ceiling.
pub const CLOSED: f32 = 0.9;
/// Metres per step of the width in the packed word.
pub const WIDTH_STEP: f32 = 150.;
/// How far from an edge of the cube the weather thins out, in half edges: least, and at most more.
const EDGE_INSET: [f32; 2] = [0.03, 0.17];
/// Points over the body that set the threshold of a layer.
const SAMPLES: u32 = 4096;

/// A body's weather, unpacked from its word (`e5_weather` in clouds.wgsl).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weather {
    word: u32,
    seed: Vec3,
    radius: f32,
    edge: f32,
    width: f32,
    closed: bool,
}

fn lattice(hx: u32, hy: u32) -> f32 {
    let mut h = hx ^ hy;
    h = (h ^ (h >> 15)).wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h & 0xffff) as f32 * (1. / 65535.)
}

/// `e5_cloud_noise`.
fn noise(p: Vec3) -> f32 {
    let cell = p.floor();
    let f = p - cell;
    let w = f * f * (Vec3::splat(3.) - 2. * f);
    let i = cell.as_ivec3();
    let corner = |x: i32, y: i32, z: i32| {
        let hx = (i.x.wrapping_add(x) as u32).wrapping_mul(0x8da6_b343);
        let hy = (i.y.wrapping_add(y) as u32).wrapping_mul(0xd816_3841);
        let hz = (i.z.wrapping_add(z) as u32).wrapping_mul(0xcb1a_b31f);
        lattice(hx ^ hz, hy)
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let plane = |z: i32| {
        let row = |y: i32| mix(corner(0, y, z), corner(1, y, z), w.x);
        mix(row(0), row(1), w.y)
    };
    mix(plane(0), plane(1), w.z)
}

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = det::clamp((x - a) / (b - a), 0., 1.);
    t * t * (3. - 2. * t)
}

impl Weather {
    /// The weather of the layer that `word` holds, on a cube of half edge `radius` metres.
    #[must_use]
    pub fn from_word(word: u32, radius: f32) -> Self {
        let mark = word >> 20;
        let width = (mark & 31) as f32;
        Self {
            word,
            seed: Vec3::new(3.71, 1.37, 2.93) * (mark >> 9) as f32
                + Vec3::new(0.83, 2.17, 1.39) * width,
            radius,
            edge: 0.05 + 0.8 * (word & 127) as f32 / 127.,
            width: WIDTH_STEP * width,
            closed: word & 128 != 0,
        }
    }

    /// Packs a layer and finds the threshold with which it covers the share `cover` of the body.
    /// `middle` is the height of its middle above the half edge, `color` its linear colour.
    #[must_use]
    pub fn fit(
        radius: f32,
        middle: f32,
        width: f32,
        cover: f32,
        color: [f32; 3],
        seed: u32,
    ) -> Self {
        let step = |value: f32, top: f32| det::clamp(value, 0., top).round() as u32;
        let [r, g, b] = color.map(|c| step(15. * det::max(c, 0.).sqrt(), 15.));
        let frame = (u32::from(cover >= CLOSED) << 7)
            | (r << 8)
            | (g << 12)
            | (b << 16)
            | (step(width / WIDTH_STEP, 31.).max(1) << 20)
            | (step(96. * middle / radius, 15.) << 25)
            | ((seed & 7) << 29);
        // More cover needs a lower threshold. Seven halvings fill the seven bits.
        let (mut low, mut high) = (0, 127);
        while low < high {
            let edge = (low + high) / 2;
            if Self::from_word(frame | edge, radius).mean_cover() > cover {
                low = edge + 1;
            } else {
                high = edge;
            }
        }
        Self::from_word(frame | low, radius)
    }

    /// The packed word for the shaders.
    #[must_use]
    pub const fn word(self) -> u32 {
        self.word
    }

    /// Height of the sheet that stands for the layer seen from space, above the half edge.
    #[must_use]
    pub fn sheet(self) -> f32 {
        self.radius * ((self.word >> 25) & 15) as f32 / 96.
    }

    /// Mean cover over points spread evenly over the six faces, at the height of the sheet. It
    /// leaves out the margin where the weather thins out towards the edges.
    #[must_use]
    pub fn mean_cover(self) -> f32 {
        let level = self.radius + self.sheet();
        let sum: f32 = (0..SAMPLES)
            .map(|n| {
                let k = f64::from(n) + 0.5;
                let uv = Vec2::new(
                    (k * 0.754_877_666_2).fract() as f32,
                    (k * 0.569_840_291_0).fract() as f32,
                ) * 2.
                    - 1.;
                let side = if n % 2 == 0 { level } else { -level };
                let flat = uv * self.radius * (1. - EDGE_INSET[0] - EDGE_INSET[1]);
                self.cover(match n / 2 % 3 {
                    0 => Vec3::new(side, flat.x, flat.y),
                    1 => Vec3::new(flat.x, side, flat.y),
                    _ => Vec3::new(flat.x, flat.y, side),
                })
            })
            .sum();
        sum / SAMPLES as f32
    }

    /// Weather at body scale, mean 0 (`e5_weather_region`).
    #[must_use]
    pub fn region(self, local: Vec3) -> f32 {
        let axis = Vec3::new(0.36, 0.8, 0.48);
        let p = local / self.radius;
        let shift = self.seed + Vec3::new(3.7, 8.5, 2.6);
        let q = 1.15 * p + shift;
        let x = noise(q) - 0.5;
        let y = noise(Vec3::new(q.y, q.z, q.x) + Vec3::splat(17.3)) - 0.5;
        let mut q = p + 0.9 * Vec3::new(x, y, -0.6 * (x + y));
        q += (0.4 * axis.dot(q)) * axis;
        let (mut sum, mut amplitude, mut frequency, mut v) = (0., 1., 2.2, 0.);
        for i in 0..2 {
            v = noise(q * frequency + 1.7 * shift + Vec3::splat(5.3 * i as f32)) - 0.5;
            sum += amplitude * v;
            q += (0.5 * amplitude * v) * Vec3::new(1., -0.5, 0.8);
            amplitude *= 0.6;
            frequency *= 2.07;
        }
        // The weather thins out before an edge of the cube, at a distance that runs with the noise.
        let a = p.abs();
        let outer = a.max_element();
        let inner = a.x + a.y + a.z - outer - a.min_element();
        let inset = EDGE_INSET[0] + EDGE_INSET[1] * det::clamp(0.5 + 1.7 * v, 0., 1.);
        let thin = 1. - smoothstep(0., inset, outer - inner);
        let (gain, loss) = if self.closed {
            (0.42, 0.25)
        } else {
            (0.95, 1.)
        };
        sum * gain - thin * loss
    }

    /// The weather at a body-fixed point with every octave (`e5_cloud_weather`).
    #[must_use]
    pub fn weather(self, local: Vec3) -> f32 {
        // Turned against the faces, as in the shader.
        let turned = Vec3::new(
            local.dot(Vec3::new(0.36, 0.48, -0.8)),
            local.dot(Vec3::new(-0.8, 0.6, 0.)),
            local.dot(Vec3::new(0.48, 0.64, 0.6)),
        );
        let mut p = turned * (1.4 / self.width) + self.seed * 1.37;
        let mut sum = self.region(local);
        let mut keep = smoothstep(-0.44, -0.34, 0.5 + sum - self.edge);
        let mut amplitude = 0.65;
        let [depth, soft, mean] = if self.closed {
            [1.8, 0.07, 0.43]
        } else {
            [1., 0.02, 0.35]
        };
        for i in 0..5 {
            if i == 2 {
                keep *= smoothstep(self.edge - 0.08, self.edge + 0.04, 0.5 + sum);
            }
            let v = noise(p) - 0.5;
            let fold = if i < 2 {
                v
            } else {
                depth * ((4. * v * v + soft).sqrt() - mean)
            };
            sum += amplitude * keep * fold;
            amplitude *= if i == 0 { 0.54 } else { 0.45 };
            let grow = if i == 0 { 2. } else { 2.3 };
            p = grow * Vec3::new(p.y, 0.8 * p.z - 0.6 * p.x, 0.8 * p.x + 0.6 * p.z)
                + Vec3::new(5.3, 1.7, 9.2);
        }
        0.5 + sum
    }

    /// The cover at a body-fixed point: one inside a cloud, zero in the clear sky.
    #[must_use]
    pub fn cover(self, local: Vec3) -> f32 {
        let (lift, reach) = if self.closed {
            (0., 0.16)
        } else {
            (0.12 * 0.35 * 0.35, 0.095)
        };
        let edge = self.edge + lift;
        smoothstep(edge - 0.045, edge + reach, self.weather(local))
    }

    /// The share of the sky that clouds hide around a place: the broad weather there against the
    /// threshold, without the single heaps. It changes over kilometres, so a meter that reads it
    /// never flickers with a passing cloud.
    #[must_use]
    pub fn local_cover(self, local: Vec3) -> f32 {
        1. / (1. + det::exp((self.edge - 0.5 - self.region(local)) / 0.082))
    }
}
