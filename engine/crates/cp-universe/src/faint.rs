//! The telescope's faint stars: stars of the galaxy model beyond the catalogue, for telescope
//! limiting magnitudes (UNIVERSUM §6.4; beauty round 1, action 7).
//!
//! The catalogue resolves every star within 50 pc ([`MAX_QUERY_RADIUS`]) and the naked-eye stars
//! out to 150 pc; an eyepiece reaches far fainter. This population fills the gap for telescopes:
//! stars farther than 50 pc and fainter than the naked-eye limit (V 6.5) down to [`FAINT_LIMIT`],
//! so the eye (limit 6.5) never sees one. They are fixed in galaxy coordinates. The sky around
//! the observer is cut into the cells of an equal-angle cube map in galaxy axes
//! ([`FAINT_CELLS`] per face edge, 0.2°), and the stars of a cell are a pure function of the
//! catalogue seed, the observer's catalogue cell and the sky cell (contract §2.5), never of a
//! pixel or a frame: the expected count follows the model's star density along the cell's line
//! of sight, the panorama's clumpy dust (bake version 3) in front of every distance, and the
//! catalogue's stellar population (its initial mass function, lifetimes, giants and white dwarfs,
//! through a fixed sample of [`POPULATION`] stars); the count is Poisson distributed, directions
//! are uniform in the cell's face angles, distances follow the density and the magnitude window,
//! and magnitude and temperature come from the population sample. The dust dims a star and
//! reddens it as it reddens the panorama, so the stars thin out in the band's dark lanes and the
//! bulge hides behind the disc as the band's light does. A caller generates only the cells of an
//! eyepiece's cone ([`FaintSky::cone`]).

use core::f64::consts::FRAC_PI_4;

use cp_core::det;
use cp_core::frames::GalaxyPos;
use cp_core::hash::{Rng, hash_combine};
use cp_core::math::DVec3;

use crate::catalogue::{NAKED_EYE_LIMIT, poisson, sample_star};
use crate::galaxy::{clumpy_dust, dust_reddening};
use crate::{
    ColorLut, HOME_POSITION, HOME_SYSTEM_ID, MAX_QUERY_RADIUS, PARSEC, SOLAR_LUMINOSITY,
    StarCatalogue, StarEntry, cell_of, star_density, star_magnitude_v,
};

/// Version of the faint population: any change of its cells, laws or constants changes it.
pub const FAINT_VERSION: u32 = 1;
/// Cells per face edge of the equal-angle cube map in galaxy axes: 0.2° of face angle, finer
/// than the dust lanes the population follows and some 25 cells to a 1° eyepiece.
pub const FAINT_CELLS: u32 = 450;
/// The faintest V magnitude of the population: the limit of the 0.3 m telescope
/// (6.5 + 2.5 lg 1469 = 14.42).
pub const FAINT_LIMIT: f64 = 14.5;
/// Stars in the fixed sample of the catalogue's stellar population.
pub const POPULATION: usize = 1 << 16;
/// Logarithmic distance steps of a line of sight, from 50 pc to [`FAR`].
const STEPS: usize = 48;
/// The far end of every line of sight: beyond the galaxy's 20 kpc disc from anywhere in it.
const FAR: f64 = 45_000.0 * PARSEC;
/// Face normals and the two axes of the face angles, fixed with [`FAINT_VERSION`].
const FACES: [[DVec3; 3]; 6] = [
    [DVec3::X, DVec3::Y, DVec3::Z],
    [DVec3::NEG_X, DVec3::Y, DVec3::NEG_Z],
    [DVec3::Y, DVec3::Z, DVec3::X],
    [DVec3::NEG_Y, DVec3::Z, DVec3::NEG_X],
    [DVec3::Z, DVec3::X, DVec3::Y],
    [DVec3::NEG_Z, DVec3::X, DVec3::NEG_Y],
];

/// One cell of the faint population's cube map: a face and the indices of its two face angles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SkyCell {
    pub face: u8,
    pub u: u16,
    pub v: u16,
}

/// One star of the faint population: unit direction in galaxy axes from the observer, distance
/// (m), V magnitude there (with its dust), temperature (K) and the V-band optical depth of the
/// dust in front of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaintStar {
    pub direction: DVec3,
    pub distance: f64,
    pub magnitude: f64,
    pub temperature: f64,
    pub dust: f64,
}

impl FaintStar {
    /// The star's colour behind its dust: the catalogue's colour table, reddened per channel
    /// relative to the V band as the panorama is (brightest channel one before the dust).
    #[must_use]
    pub fn color(&self, lut: &ColorLut) -> [f32; 3] {
        let k = dust_reddening();
        let c = lut.color(self.temperature);
        core::array::from_fn(|i| (c[i] * det::exp(-self.dust * (k[i] - 1.0))) as f32)
    }
}

/// A line of sight through a cell: the cumulative expected number of stars at the end of every
/// distance step, and the V-band optical depth of the dust at every step boundary.
struct Line {
    count: [f64; STEPS],
    dust: [f64; STEPS + 1],
}

/// Extinction in magnitudes per unit of optical depth.
const MAGNITUDES_PER_DEPTH: f64 = 1.085_736_204_758_129_6;

/// The faint population around one observer.
#[derive(Clone, Debug)]
pub struct FaintSky {
    seed: u64,
    /// The observer's offset from the galactic centre (m).
    centre: DVec3,
    /// Absolute V magnitude and temperature of the population sample, by magnitude.
    population: Vec<(f64, f64)>,
}

/// The width of a cell in face angle (radians).
fn cell_angle() -> f64 {
    2.0 * FRAC_PI_4 / f64::from(FAINT_CELLS)
}

/// The face, and the two face angles in `[-π/4, π/4]`, of unit direction `d`.
fn face_angles(d: DVec3) -> (usize, f64, f64) {
    let a = d.abs();
    let face = if a.x >= a.y && a.x >= a.z {
        usize::from(d.x < 0.0)
    } else if a.y >= a.z {
        2 + usize::from(d.y < 0.0)
    } else {
        4 + usize::from(d.z < 0.0)
    };
    let [n, u, v] = FACES[face];
    let z = d.dot(n);
    (face, det::atan(d.dot(u) / z), det::atan(d.dot(v) / z))
}

/// The unit direction at face angles `(a, b)` of `face`.
fn direction(face: usize, a: f64, b: f64) -> DVec3 {
    let [n, u, v] = FACES[face];
    (n + u * det::tan(a) + v * det::tan(b)).normalize()
}

/// The index of the cell edge band of face angle `a`.
fn index(a: f64) -> i64 {
    (((a + FRAC_PI_4) / cell_angle()) as i64).clamp(0, i64::from(FAINT_CELLS) - 1)
}

/// The solid angle of the face rectangle `[x0, x1] × [y0, y1]` in tangents of the face angles.
fn solid_angle(x0: f64, x1: f64, y0: f64, y1: f64) -> f64 {
    let f = |x: f64, y: f64| det::atan(x * y / (1.0 + x * x + y * y).sqrt());
    f(x1, y1) - f(x0, y1) - f(x1, y0) + f(x0, y0)
}

impl SkyCell {
    /// The face angles of the cell's lower corner.
    fn corner(self) -> (f64, f64) {
        (
            -FRAC_PI_4 + f64::from(self.u) * cell_angle(),
            -FRAC_PI_4 + f64::from(self.v) * cell_angle(),
        )
    }

    /// The cell's centre direction.
    #[must_use]
    pub fn centre(self) -> DVec3 {
        let (a, b) = self.corner();
        let half = 0.5 * cell_angle();
        direction(usize::from(self.face), a + half, b + half)
    }

    /// The cell's solid angle (sr).
    #[must_use]
    pub fn solid_angle(self) -> f64 {
        let (a, b) = self.corner();
        let w = cell_angle();
        solid_angle(det::tan(a), det::tan(a + w), det::tan(b), det::tan(b + w))
    }
}

impl FaintSky {
    /// The faint population of `catalogue` around `observer`. Builds the population sample
    /// (some ten milliseconds): call it off the frame thread.
    #[must_use]
    pub fn new(catalogue: &StarCatalogue, observer: &GalaxyPos) -> Self {
        let mut seed = hash_combine(catalogue.seed(), u64::from(FAINT_VERSION));
        for axis in cell_of(observer) {
            seed = hash_combine(seed, axis as u64);
        }
        let sample = Rng::new(hash_combine(seed, 0x504F_5055), 0x4641_494E);
        let mut population: Vec<(f64, f64)> = (0..POPULATION as u64)
            .map(|i| {
                let (temperature, luminosity) = sample_star(&mut sample.fork(i));
                let entry = StarEntry {
                    id: HOME_SYSTEM_ID,
                    position: HOME_POSITION,
                    temperature,
                    luminosity: luminosity * SOLAR_LUMINOSITY,
                    system_seed: 0,
                };
                (star_magnitude_v(&entry, 10.0 * PARSEC), temperature)
            })
            .collect();
        population.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        Self {
            seed,
            centre: GalaxyPos::delta(&GalaxyPos::ORIGIN, observer),
            population,
        }
    }

    /// The cells whose stars a cone around unit `axis` of `half_angle` radians (in galaxy axes)
    /// can hold, in cell order. A cell belongs when its centre lies within the half angle plus
    /// a cell diagonal.
    #[must_use]
    pub fn cone(axis: DVec3, half_angle: f64) -> Vec<SkyCell> {
        let axis = axis.normalize();
        let reach = det::min(half_angle + 1.5 * cell_angle(), 0.5 * core::f64::consts::PI);
        let side = axis.any_orthonormal_vector();
        let other = axis.cross(side);
        // The face-angle box of the cone on every face it touches, from its axis and three rings.
        let mut boxes: [Option<[i64; 4]>; 6] = [None; 6];
        let mut add = |d: DVec3| {
            let (face, a, b) = face_angles(d);
            let (i, j) = (index(a), index(b));
            let b = boxes[face].get_or_insert([i, i, j, j]);
            *b = [b[0].min(i), b[1].max(i), b[2].min(j), b[3].max(j)];
        };
        add(axis);
        for ring in 1..=3 {
            let r = reach * f64::from(ring) / 3.0;
            let (sin, cos) = det::sin_cos(r);
            for k in 0..256 {
                let (s, c) = det::sin_cos(f64::from(k) * core::f64::consts::TAU / 256.0);
                add(axis * cos + (side * c + other * s) * sin);
            }
        }
        let limit = det::cos(reach);
        let mut cells = Vec::new();
        for (face, b) in boxes.iter().enumerate() {
            let Some([u0, u1, v0, v1]) = *b else {
                continue;
            };
            let last = i64::from(FAINT_CELLS) - 1;
            for u in (u0 - 2).max(0)..=(u1 + 2).min(last) {
                for v in (v0 - 2).max(0)..=(v1 + 2).min(last) {
                    let cell = SkyCell {
                        face: face as u8,
                        u: u as u16,
                        v: v as u16,
                    };
                    if cell.centre().dot(axis) >= limit {
                        cells.push(cell);
                    }
                }
            }
        }
        cells
    }

    /// The share of the population sample whose absolute magnitude lies in `(low, high]`, as
    /// the index range of the sample.
    fn window(&self, low: f64, high: f64) -> core::ops::Range<usize> {
        let at = |m: f64| self.population.partition_point(|p| p.0 <= m);
        at(low)..at(high)
    }

    /// The distance modulus at `r` metres.
    fn modulus(r: f64) -> f64 {
        5.0 * det::log10(r / (10.0 * PARSEC))
    }

    /// The line of sight through the cell's centre, from 50 pc out: the expected number of the
    /// cell's stars and the dust in front of them.
    fn line_of_sight(&self, cell: SkyCell) -> Line {
        let dir = cell.centre();
        let omega = cell.solid_angle();
        let step = det::ln(FAR / MAX_QUERY_RADIUS) / STEPS as f64;
        // The dust inside the catalogue's 50 pc, in one step.
        let mut dust = [0.0; STEPS + 1];
        dust[0] = clumpy_dust(self.centre + dir * (0.5 * MAX_QUERY_RADIUS)) * MAX_QUERY_RADIUS;
        let mut count = [0.0; STEPS];
        let mut sum = 0.0;
        for k in 0..STEPS {
            let r = MAX_QUERY_RADIUS * det::exp((k as f64 + 0.5) * step);
            let p = self.centre + dir * r;
            let depth = clumpy_dust(p) * r * step;
            dust[k + 1] = dust[k] + depth;
            let n = star_density(p);
            if n > 0.0 {
                let shift = Self::modulus(r) + MAGNITUDES_PER_DEPTH * (dust[k] + 0.5 * depth);
                let w = self.window(NAKED_EYE_LIMIT - shift, FAINT_LIMIT - shift);
                let share = w.len() as f64 / POPULATION as f64;
                sum += n * r * r * r * step * omega * share;
            }
            count[k] = sum;
        }
        Line { count, dust }
    }

    /// The expected number of stars of `cell`.
    #[must_use]
    pub fn expected(&self, cell: SkyCell) -> f64 {
        self.line_of_sight(cell).count[STEPS - 1]
    }

    /// The stars of `cell`, a pure function of the population and the cell.
    #[must_use]
    pub fn stars(&self, cell: SkyCell) -> Vec<FaintStar> {
        let line = self.line_of_sight(cell);
        let total = line.count[STEPS - 1];
        let mut key = hash_combine(self.seed, u64::from(cell.face));
        key = hash_combine(key, u64::from(cell.u));
        key = hash_combine(key, u64::from(cell.v));
        let rng = Rng::new(key, 0x4345_4C4C);
        let count = poisson(&mut rng.fork(0), total).min(u32::from(u16::MAX));
        let step = det::ln(FAR / MAX_QUERY_RADIUS) / STEPS as f64;
        let (a, b) = cell.corner();
        let mut stars = Vec::with_capacity(count as usize);
        for i in 1..=u64::from(count) {
            let mut star = rng.fork(i);
            let k = line
                .count
                .partition_point(|&c| c < star.f64() * total)
                .min(STEPS - 1);
            let within = star.f64();
            let r = MAX_QUERY_RADIUS * det::exp((k as f64 + within) * step);
            let dust = line.dust[k] + within * (line.dust[k + 1] - line.dust[k]);
            let mu = Self::modulus(r) + MAGNITUDES_PER_DEPTH * dust;
            let w = self.window(NAKED_EYE_LIMIT - mu, FAINT_LIMIT - mu);
            let pick = star.f64();
            let (u, v) = (star.f64(), star.f64());
            if w.is_empty() {
                continue;
            }
            let index = w.start + ((pick * w.len() as f64) as usize).min(w.len() - 1);
            let (absolute, temperature) = self.population[index];
            stars.push(FaintStar {
                direction: direction(
                    usize::from(cell.face),
                    a + u * cell_angle(),
                    b + v * cell_angle(),
                ),
                distance: r,
                magnitude: absolute + mu,
                temperature,
                dust,
            });
        }
        stars
    }
}

#[cfg(test)]
mod tests;
